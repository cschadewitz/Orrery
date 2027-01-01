//! `StepCalls`: every `ctx.*` call of a plugin, with its value and the step and state that come back.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, LogLevel, OrreryError, Result, json, silent_logger};
use orrery_hooks::plugin_host::StepCalls;
use orrery_js::json::to_value;
use orrery_model::NodeDef;
use orrery_run::human_input::HumanInputPending;
use orrery_run::orchestrator::ForkPoint;
use orrery_run::step::{ChildTarget, NodeExecutor, NodeExecutorRegistry, StepContext, StepOutcome};
use orrery_testkit::{Lines, local, settle, until};
use pretty_assertions::assert_eq;

use crate::support::{SECRET, TestStep, caught_up, data, executing, executor, plugins};

async fn step() -> Rc<TestStep> {
    TestStep::new(json!({ "type": "custom:echo", "message": "hello" })).await
}

/// An executor that answers with what `calls`, an async function body, returns.
fn returning(calls: &str) -> String {
    format!(
        "async (ctx, step, id) => ({{ kind: 'completed', result: {{ artifactIds: [], data: await (async () => {{ {calls} }})() }} }})"
    )
}

/// An executor whose answer has the error that `call` was answered with.
fn failing(call: &str) -> String {
    returning(&format!(
        "try {{ await {call}; }} catch (error) {{ return error; }} return {{}};"
    ))
}

#[test]
fn emit_records_the_event_and_gives_it_with_the_run_as_it_is_now() {
    local(async {
        let step = step().await;
        let event = "{ type: 'step.started', payload: { stepRunId: 'step_1' } }";
        let answer = data(
            step.execute(&returning(&format!("return ctx('emit', {{ event: {event} }})")))
                .await,
        );
        assert_eq!(answer["value"]["type"], "step.started");
        assert_eq!(
            (&answer["value"]["runId"], &answer["value"]["seq"]),
            (&json!("run_1"), &json!(2))
        );
        assert_eq!(answer["step"]["status"], "running");
        assert_eq!(answer["state"]["steps"]["step_1"]["status"], "running");
        assert_eq!(answer["publicState"]["steps"]["step_1"]["status"], "running");
        assert_eq!(
            step.events("step.started").await,
            [json!({ "stepRunId": "step_1", "inputArtifactIds": [] })]
        );
    });
}

#[test]
fn an_event_that_no_run_can_have_is_refused_and_nothing_is_recorded() {
    local(async {
        let step = step().await;
        for event in [
            "{ type: 'my.event', payload: {} }",
            "{ type: 'step.started', payload: {} }",
            "'text'",
        ] {
            let error = data(
                step.execute(&failing(&format!("ctx('emit', {{ event: {event} }})")))
                    .await,
            );
            assert_eq!(error["code"], "RUN_STATE", "{event}: {error}");
        }
        assert_eq!(step.events("step.started").await, [Json::Null; 0]);
    });
}

#[test]
fn expressions_and_templates_see_the_run_and_what_the_plugin_adds() {
    local(async {
        let step = step().await;
        let answers = step
            .execute(&returning(
                r#"return {
                    context: await ctx("evalContext", { extra: { mine: 1 } }),
                    bare: await ctx("evalContext"),
                    found: await ctx("evaluate", { expr: "vars.topic + mine", extra: { mine: "!" } }),
                    absent: await ctx("evaluate", { expr: "vars.nothing" }),
                    text: await ctx("render", { body: "On {{ vars.topic }}, {{ mine.a }}", extra: { mine: { a: 2 } } }),
                }"#,
            ))
            .await;
        let answers = data(answers);
        let context = &answers["context"]["value"];
        assert_eq!(
            (&context["vars"]["topic"], &context["mine"]),
            (&json!("tides"), &json!(1))
        );
        assert_eq!(answers["bare"]["value"].get("mine"), None);
        assert_eq!(answers["found"]["value"], "tides!");
        assert_eq!(answers["absent"].get("value"), None);
        assert_eq!(answers["text"]["value"], "On tides, 2");
        assert_eq!(answers["text"]["step"]["id"], "step_1");
        assert_eq!(answers["text"].get("state"), None);
    });
}

#[test]
fn an_artifact_is_recorded_read_and_listed() {
    local(async {
        let step = step().await;
        let answers = step
            .execute(&returning(
                r#"const spec = { kind: "note", name: "plan" };
                const extra = { path: "plan.md", parents: ["art_0"], agentId: "a" };
                return {
                    recorded: await ctx("recordArtifact", { spec, content: "the plan", extra, check: false }),
                    json: await ctx("recordArtifact", { spec: { kind: "data" }, content: "", extra: { json: null }, check: false }),
                    inputs: await ctx("resolveInputs", { refs: [{ name: "plan" }, { name: "none" }, { name: "none", required: false }] }),
                    visible: await ctx("visibleArtifacts"),
                }"#,
            ))
            .await;
        let answers = data(answers);
        let recorded = &answers["recorded"];
        assert_eq!(
            (&recorded["value"]["path"], &recorded["value"]["parents"]),
            (&json!("plan.md"), &json!(["art_0"]))
        );
        assert_eq!(recorded["value"]["producedBy"]["agentId"], "a");
        assert_eq!(recorded["state"]["artifacts"]["art_1"], recorded["value"]);
        let stored = step.run.stores().artifacts.content("art_2").await.unwrap();
        assert_eq!(stored, "null");
        let inputs = &answers["inputs"]["value"];
        assert_eq!(
            (&inputs[0]["name"], &inputs[0]["content"]),
            (&json!("plan"), &json!("the plan"))
        );
        assert_eq!((&inputs[1], &inputs[2]), (&Json::Null, &Json::Null));
        assert!(answers["inputs"].get("state").is_some());
        assert_eq!(answers["visible"]["value"][0], json!(["plan", recorded["value"]]));
        let error = data(
            step.execute(&failing(
                "ctx('resolveInputs', { refs: [{ name: 'none', required: true }] })",
            ))
            .await,
        );
        assert_eq!(error["code"], "ARTIFACT_MISSING");
    });
}

#[test]
fn an_artifact_of_bytes_is_recorded_as_they_are() {
    local(async {
        let step = step().await;
        let recording = |spec: &str, bytes: &str| {
            format!(
                "ctx('recordBinaryArtifact', {{ spec: {spec}, bytes: {bytes}, extra: {{ path: '/a.png', agentId: 'a' }} }})"
            )
        };
        let recorded = recording("{ kind: 'picture', mediaType: 'image/png' }", "'/wCAUE5H'");
        let answer = data(step.execute(&returning(&format!("return {recorded}"))).await);
        let artifact = &answer["value"];
        assert_eq!(
            (&artifact["name"], &artifact["mediaType"], &artifact["path"]),
            (&json!("picture"), &json!("image/png"), &json!("/a.png"))
        );
        assert_eq!(
            (&artifact["size"], &artifact["producedBy"]["agentId"]),
            (&json!(6), &json!("a"))
        );
        assert_eq!(answer["state"]["artifacts"]["art_1"], *artifact);
        let stored = step.run.stores().artifacts.bytes("art_1").await.unwrap();
        assert_eq!(stored, b"\xff\x00\x80PNG");
        for (spec, bytes) in [
            ("{ kind: 'picture' }", "''"),
            ("{ kind: 'picture', mediaType: 'image/png' }", "7"),
        ] {
            let error = data(step.execute(&failing(&recording(spec, bytes))).await);
            assert!(
                error["message"].as_str().unwrap().contains("ctx.recordBinaryArtifact"),
                "{error}"
            );
        }
        assert_eq!(step.events("artifact.recorded").await.len(), 1);
    });
}

#[test]
fn a_check_sees_what_will_be_stored_and_its_refusal_or_error_is_the_calls() {
    local(async {
        let step = step().await;
        let methods = executing(&failing(&format!(
            "ctx('recordArtifact', {{ spec: {{ kind: 'note' }}, content: step.node.message + ' {SECRET}', extra: {{}}, check: true }})"
        )));
        let checking = |check: &str| {
            format!("Object.assign({methods}, {{ 'artifact.check': ({{ ctx, call, stored }}) => {{ {check} }} }})")
        };
        for (check, code, message) in [
            (
                "return `${ctx} ${call} ${stored}`",
                "ARTIFACT_INVALID",
                "1 1 hello [REDACTED]",
            ),
            ("return 7", "ARTIFACT_INVALID", "7"),
            (
                "throw { kind: 'orrery', code: 'NOT_SUPPORTED', message: 'cannot check' }",
                "NOT_SUPPORTED",
                "cannot check",
            ),
        ] {
            step.run.add_runtime_secrets([SECRET.to_owned()]);
            let host = plugins(&checking(check)).await;
            let steps = StepCalls::new(&host, Rc::default(), silent_logger());
            let error = data(executor(&host, "custom:echo", &steps).execute(step.clone()).await);
            assert_eq!((&error["code"], &error["message"]), (&json!(code), &json!(message)));
        }
        assert_eq!(step.events("artifact.recorded").await, [Json::Null; 0]);
        let host = plugins(&checking("return undefined")).await;
        let steps = StepCalls::new(&host, Rc::default(), silent_logger());
        assert_eq!(
            data(executor(&host, "custom:echo", &steps).execute(step.clone()).await),
            json!({})
        );
        assert_eq!(step.events("artifact.recorded").await.len(), 1);
    });
}

#[test]
fn a_child_run_gets_its_options_and_the_plugins_cancellation() {
    local(async {
        let step = step().await;
        let answers = step
            .execute(&returning(
                r#"const graph = { start: "a", nodes: { a: { type: "start" } }, edges: [] };
                const options = {
                    vars: { n: 1 }, branch: "wait", workItemId: "wi_1",
                    workspace: { hostId: "local", cwd: "/child" }, overrides: { roles: { planner: "b" } },
                };
                const waiting = ask("ctx.runChild", { ctx: step.ctx, target: { workflow: "review" }, options });
                const inline = await ctx("runChild", { target: { graph, inlineId: "test::a" }, options: {} });
                cancel(waiting.id, "not needed");
                return { inline, waited: await waiting.answer };
                function cancel(id, reason) { say({ op: "cancel", id, reason }); }"#,
            ))
            .await;
        let answers = data(answers);
        assert_eq!(answers["inline"]["value"]["run"]["id"], "run_child");
        assert_eq!(answers["waited"]["value"]["value"]["run"]["id"], "not needed");
        let children = step.children.borrow();
        let (target, options) = &children[0];
        assert!(matches!(target, ChildTarget::Workflow(id) if id == "review"));
        assert_eq!(options.vars.as_ref().unwrap()["n"], 1);
        assert_eq!(
            (
                options.work_item_id.as_deref(),
                &*options.workspace.as_ref().unwrap().cwd
            ),
            (Some("wi_1"), "/child")
        );
        assert_eq!(
            options.overrides.as_ref().unwrap().roles.as_ref().unwrap()["planner"],
            "b"
        );
        let (target, options) = &children[1];
        assert!(
            matches!(target, ChildTarget::Inline { graph, inline_id } if inline_id == "test::a" && graph.start == "a")
        );
        assert!(options.vars.is_none() && options.workspace.is_none() && options.overrides.is_none());
    });
}

const QUERY: &str = "{ runId: 'run_1', stepRunId: 'step_1', requestId: 'hin_1', kind: 'question', question: 'Which?', options: [{ id: 'a', label: 'A' }], context: { why: 1 } }";

#[test]
fn a_question_goes_to_the_steps_port_and_its_answer_comes_back() {
    local(async {
        let step = step().await;
        let ask = format!("return ctx('ask', {{ query: {QUERY} }})");
        step.asked.answer.replace(Some(Ok(Some("a".to_owned()))));
        let answer = data(step.execute(&returning(&ask)).await);
        assert_eq!((&answer["value"], answer.get("state").is_some()), (&json!("a"), true));
        let query = step.asked.queries.borrow()[0].clone();
        assert_eq!((&*query.question, &*query.options[0].label), ("Which?", "A"));
        assert_eq!(query.context["why"], 1);
        assert!(query.live.borrow().is_none());
        step.asked.answer.replace(Some(Ok(None)));
        assert_eq!(data(step.execute(&returning(&ask)).await).get("value"), None);

        // The port parks the run, and the plugin lets the error through.
        step.asked.answer.replace(Some(Err(HumanInputPending::error(&query))));
        let parked = step
            .execute(&format!("(ctx) => ctx('ask', {{ query: {QUERY} }})"))
            .await
            .unwrap_err();
        assert_eq!(parked.attached::<HumanInputPending>().unwrap().question, "Which?");
    });
}

#[test]
fn a_question_with_little_more_than_its_text_parks_the_run_too() {
    local(async {
        let step = step().await;
        let ask = "(ctx, step) => ctx('ask', { query: { stepRunId: 'step_1', nodeId: 'work', question: 'Whose?' } })";
        step.asked.answer.replace(Some(Ok(None)));
        // The answer is no outcome, which is all the same here.
        step.execute(ask).await.unwrap();
        let query = step.asked.queries.borrow()[0].clone();
        assert!(!query.held_by_agent_turn() && query.options.is_empty());
        step.asked.answer.replace(Some(Err(HumanInputPending::error(&query))));
        let parked = step.execute(ask).await.unwrap_err();
        assert_eq!(parked.message(), "waiting for a human: Whose?");
        assert_eq!(to_value(parked.details().unwrap()), json!({ "stepRunId": "step_1" }));
        assert!(parked.attached::<HumanInputPending>().is_some());
    });
}

#[test]
fn a_question_is_cancelled_with_the_plugins_reason() {
    local(async {
        let step = step().await;
        let answer = step
            .execute(&returning(&format!(
                "const asked = ask('ctx.ask', {{ ctx: step.ctx, query: {QUERY} }});
                say({{ op: 'cancel', id: asked.id, reason: 'never mind' }});
                return (await asked.answer).value;"
            )))
            .await;
        assert_eq!(data(answer)["value"], "never mind");
    });
}

/// Tells what it sees of its step.
struct Looking {
    signal: RefCell<Option<orrery_base::AbortSignal>>,
}

#[async_trait(?Send)]
impl NodeExecutor for Looking {
    fn node_type(&self) -> &str {
        "set"
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        self.signal.replace(Some(ctx.signal().clone()));
        if ctx.node().r#type() == "end" {
            ctx.signal().wait().await;
            return Ok(StepOutcome::failed(ErrorCode::Cancelled, "stopped"));
        }
        let fork = ctx
            .prepare_fork("earlier", ForkPoint::End)
            .await
            .expect("a fork")
            .unwrap_err();
        let subagents = ctx.resolve_subagents(&[]).expect("subagents").unwrap_err();
        let Json::Object(seen) = json!({
            "node": to_value(&**ctx.node()),
            "nodeId": ctx.node_id(),
            "topic": ctx.render("{{ vars.topic }}", None).await?,
            "poll": ctx.artifact_watch_poll_ms(),
            "fork": fork.message(),
            "subagents": subagents.message(),
            "definition": ctx.definition().id,
        }) else {
            unreachable!()
        };
        Ok(StepOutcome::completed_data(seen))
    }
}

fn looking() -> (Rc<Looking>, NodeExecutorRegistry) {
    let looking = Rc::new(Looking {
        signal: RefCell::default(),
    });
    let builtins = NodeExecutorRegistry::new();
    builtins.register(looking.clone());
    (looking, builtins)
}

#[test]
fn a_builtin_executor_runs_for_the_step_with_the_node_the_plugin_gives() {
    local(async {
        let step = step().await;
        let execute = returning(
            r#"const own = await ctx("builtin", { type: "set", node: step.node });
            const other = await ctx("builtin", { type: "set", node: { type: "set", vars: { a: "1" } } });
            return { own, other };"#,
        );
        let answers = data(step.execute_beside(&execute, looking().1).await);
        let seen = &answers["own"]["value"];
        assert_eq!(seen["kind"], "completed");
        assert_eq!(
            seen["result"]["data"],
            json!({
                "node": { "type": "custom:echo", "message": "hello" }, "nodeId": "work", "topic": "tides", "poll": 25,
                "fork": "no fork of earlier", "subagents": "no subagents", "definition": "test",
            })
        );
        assert_eq!(
            answers["other"]["value"]["result"]["data"]["node"],
            json!({ "type": "set", "vars": { "a": "1" } })
        );
        assert!(answers["own"].get("state").is_some());
        let missing = data(
            step.execute(&failing("ctx('builtin', { type: 'gate', node: {} })"))
                .await,
        );
        assert_eq!(
            (&missing["code"], &missing["message"]),
            (
                &json!("NOT_SUPPORTED"),
                &json!("the daemon has no executor of its own for node type 'gate'")
            )
        );
    });
}

#[test]
fn a_builtin_executor_is_stopped_by_the_signal_the_plugin_gave_it() {
    local(async {
        let step = step().await;
        let (looking, builtins) = looking();
        let execute = returning(
            "const asked = ask('ctx.builtin', { ctx: step.ctx, type: 'set', node: { type: 'end', outcome: 'success' } });
            say({ op: 'cancel', id: asked.id, reason: 'took too long' });
            return (await asked.answer).value;",
        );
        let answer = data(step.execute_beside(&execute, builtins).await);
        assert_eq!(
            answer["value"],
            json!({ "kind": "failed", "error": { "code": "CANCELLED", "message": "stopped" }, "retryable": false })
        );
        let reason = looking.signal.borrow().as_ref().unwrap().reason();
        assert_eq!(&*reason.unwrap().to_js_string(), "took too long");
        assert!(!step.stop.signal().aborted());
    });
}

#[test]
fn a_builtin_executor_is_stopped_when_the_host_ends_under_it() {
    local(async {
        let step = step().await;
        let (looking, builtins) = looking();
        let execute = "async (ctx) => { ctx('builtin', { type: 'set', node: { type: 'end', outcome: 'success' } }); await ctx('request'); process.exit(0); }";
        let error = step.execute_beside(execute, builtins).await.unwrap_err();
        assert_eq!(error.message(), "the plugin host has ended");
        let signal = looking.signal.borrow().clone().unwrap();
        until(|| signal.aborted()).await;
        assert!(!step.stop.signal().aborted());
    });
}

#[test]
fn the_runs_request_and_work_item_are_nothing_when_it_has_none() {
    local(async {
        let step = step().await;
        let answers = data(
            step.execute(&returning(
                "return { request: await ctx('request'), item: await ctx('workItem') }",
            ))
            .await,
        );
        for answer in [&answers["request"], &answers["item"]] {
            assert_eq!((answer.get("value"), &answer["step"]["id"]), (None, &json!("step_1")));
        }
    });
}

#[test]
fn the_stores_can_be_read_and_not_written() {
    local(async {
        let step = step().await;
        let answers = step
            .execute(&returning(
                r#"await ctx("recordArtifact", { spec: { kind: "note" }, content: "hé", extra: {}, check: false });
                const read = async (store, method, ...args) => (await ctx("store", { store, method, args })).value;
                return {
                    all: (await read("events", "read", "run_1")).length,
                    types: (await read("events", "readTypes", "run_1", ["run.created", "my.event"])).length,
                    page: (await read("events", "readRange", "run_1", { after: 0, limit: 1 })).map((event) => event.seq),
                    whole: (await read("events", "readRange", "run_1")).length,
                    last: await read("events", "lastSeq", "run_1"),
                    none: (await read("events", "lastSeq", "run_9")) ?? "nothing",
                    runs: await read("events", "listRuns"),
                    artifact: (await read("artifacts", "get", "art_1")).kind,
                    unknown: (await read("artifacts", "get", "art_9")) ?? "nothing",
                    content: await read("artifacts", "content", "art_1"),
                    bytes: await read("artifacts", "bytes", "art_1"),
                    notes: (await read("artifacts", "list", { kind: "note" })).length,
                    others: (await read("artifacts", "list", { kind: "plan" })).length,
                    listed: (await read("artifacts", "list")).length,
                };"#,
            ))
            .await;
        assert_eq!(
            data(answers),
            json!({
                "all": 3, "types": 1, "page": [1], "whole": 3, "last": 2, "none": "nothing", "runs": ["run_1"],
                "artifact": "note", "unknown": "nothing", "content": "hé", "bytes": "aMOp",
                "notes": 1, "others": 0, "listed": 1,
            })
        );
        for (store, method) in [("events", "append"), ("artifacts", "put"), ("leases", "acquire")] {
            let call = format!("ctx('store', {{ store: '{store}', method: '{method}', args: [] }})");
            let error = data(step.execute(&failing(&call)).await);
            assert_eq!(error["code"], "NOT_SUPPORTED");
            assert!(
                error["message"]
                    .as_str()
                    .unwrap()
                    .contains(&format!("'{method}' of the store '{store}'"))
            );
        }
    });
}

#[test]
fn a_parameter_of_the_wrong_shape_is_an_error_of_that_call() {
    local(async {
        let step = step().await;
        for (call, message) in [
            ("ctx('render', { body: 5 })", "ctx.render: 'body' is not what it takes"),
            ("ctx('evaluate', {})", "ctx.evaluate: 'expr' is not what it takes"),
            (
                "ctx('runChild', { target: {}, options: {} })",
                "ctx.runChild: 'target' is not what it takes",
            ),
            ("ctx('ask', { query: {} })", "ctx.ask: 'query' is not what it takes"),
            (
                "ctx('store', { store: 'events', method: 'read', args: [] })",
                "ctx.store: 'args' is not what it takes",
            ),
        ] {
            let error = data(step.execute(&failing(call)).await);
            assert!(error["message"].as_str().unwrap().starts_with(message), "{error}");
        }
    });
}

#[test]
fn a_step_that_is_over_can_do_nothing_more() {
    local(async {
        let step = step().await;
        let methods = executing(
            "(ctx, step) => { globalThis.late = ctx; return { kind: 'completed', result: { artifactIds: [], data: { ctx: step.ctx } } }; }",
        );
        let late = "{ late: async () => { try { return await globalThis.late('render', { body: 'x' }) } catch (error) { return error } } }";
        let host = plugins(&format!("Object.assign({methods}, {late})")).await;
        let steps = StepCalls::new(&host, Rc::default(), silent_logger());
        let executor = executor(&host, "custom:echo", &steps);
        assert_eq!(data(executor.execute(step.clone()).await)["ctx"], 1);
        let refused = json!({
            "kind": "orrery", "code": "RUN_STATE",
            "message": "the step is over: its executor has answered, so its context can do nothing more",
        });
        assert_eq!(host.call("late", json!({}), None).await.unwrap(), Some(refused));
        // Another step has another number.
        assert_eq!(data(executor.execute(step.clone()).await)["ctx"], 2);
    });
}

#[test]
fn log_lines_go_through_the_steps_logger_or_the_daemons() {
    local(async {
        let step = step().await;
        let daemon = Lines::new();
        let methods = executing(&format!(
            "(ctx, step) => {{
                notify('log', {{ level: 'info', msg: 'key {SECRET}', fields: {{ n: 1 }}, ctx: step.ctx }});
                notify('log', {{ level: 'error', msg: 'from a plugin', fields: {{ plugin: 'p' }} }});
                globalThis.ctx = step.ctx;
                return {{ kind: 'completed', result: {{ artifactIds: [] }} }};
            }}"
        ));
        let late =
            format!("{{ late: () => notify('log', {{ level: 'info', msg: '{SECRET}', ctx: globalThis.ctx }}) }}");
        let host = plugins(&format!("Object.assign({methods}, {late})")).await;
        let steps = StepCalls::new(&host, Rc::default(), daemon.clone());
        executor(&host, "custom:echo", &steps)
            .execute(step.clone())
            .await
            .unwrap();
        let line = step.lines.take().remove(0);
        assert_eq!((line.level, &*line.message), (LogLevel::Info, "key [REDACTED]"));
        assert_eq!(Json::Object(line.fields), json!({ "step": "work", "n": 1 }));
        let line = daemon.take().remove(0);
        assert_eq!(
            (line.level, &*line.message, &line.fields["plugin"]),
            (LogLevel::Error, "from a plugin", &json!("p"))
        );
        host.call("late", json!({}), None).await.unwrap();
        assert!(step.lines.all().is_empty());
        let line = daemon.take().remove(0);
        assert_eq!(
            line.message,
            "a plugin logged a line for a step that is over; it is left out"
        );
        // Without a step to serve, the daemon's lines still go through.
        drop(steps);
        host.call("late", json!({}), None).await.unwrap();
        assert_eq!(daemon.take().len(), 1);
    });
}

#[test]
fn a_step_still_works_while_another_of_the_same_host_runs() {
    local(async {
        let (first, second) = (
            step().await,
            TestStep::new(json!({ "type": "custom:echo", "message": "second" })).await,
        );
        let execute = "async (ctx, step) => { const said = await ctx('render', { body: step.node.message }); if (step.node.message === 'hello') await cancellation(id); return { kind: 'completed', result: { artifactIds: [], data: { said: said.value } } }; }";
        let host = plugins(&executing(execute)).await;
        let steps = StepCalls::new(&host, Rc::default(), silent_logger());
        let executor = executor(&host, "custom:echo", &steps);
        let running = orrery_base::spawn({
            let (executor, first) = (executor.clone(), first.clone());
            async move { executor.execute(first).await }
        });
        settle().await;
        assert_eq!(data(executor.execute(second).await)["said"], "second");
        assert!(!running.is_finished());
        first.stop.abort("enough");
        assert_eq!(data(running.await.unwrap())["said"], "hello");
        caught_up(&host).await;
    });
}

#[test]
fn an_error_of_a_builtin_executor_reaches_the_plugin_as_it_is() {
    struct Failing;
    #[async_trait(?Send)]
    impl NodeExecutor for Failing {
        fn node_type(&self) -> &str {
            "gate"
        }
        async fn execute(&self, _: Rc<dyn StepContext>) -> Result<StepOutcome> {
            Err(OrreryError::new(ErrorCode::AgentNotFound, "nobody").with_details(json!({ "known": [] })))
        }
        fn validate(&self, _: &NodeDef) -> Option<orrery_core::workflow::NodeValidation> {
            None
        }
    }
    local(async {
        let step = step().await;
        let builtins = NodeExecutorRegistry::new();
        builtins.register(Rc::new(Failing));
        let execute = failing("ctx('builtin', { type: 'gate', node: step.node })");
        let error = data(step.execute_beside(&execute, builtins).await);
        assert_eq!(
            error,
            json!({ "kind": "orrery", "code": "AGENT_NOT_FOUND", "message": "nobody", "details": { "known": [] } })
        );
    });
}
