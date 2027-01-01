//! `hooks-tool-handlers-1943.test.ts` (#1943): the `mcp` and `orrery` handlers' definitions. An `orrery`
//! hook names only a read tool, or `cancel_run` (and `pause`, once the registry has it) on the run that
//! triggered it: any other run or mutate tool, a run tool on an event without a run, and a `runId` that is
//! not the triggering run are refused at validation. An `mcp` hook names a catalog server, checked where
//! configuration is validated. Templates take whole envelope fields and literals; nothing is interpolated.

use orrery_base::{Json, json};
use orrery_core::config::parse_orrery_config;
use orrery_core::features::only_features;
use orrery_core::hooks::*;
use orrery_js::json::{from_value, to_value};
use orrery_model::{
    ACTOR_VIA_SCHEMA, ActorVia, CONFIG_HOOKS_VERSION, HOOK_DEFINITION_SCHEMA, ORRERY_CONFIG_SCHEMA, RUN_ACTOR_SCHEMA,
    WORKFLOW_DEFINITION_SCHEMA,
};

use crate::support::*;

/// A hook at `event` with `handler`.
fn at(event: Json, handler: Json) -> Json {
    with(&json!({ "id": "h", "event": event }), handler)
}

fn calling(event: &str, tool: &str) -> Json {
    at(json!(event), json!({ "orrery": { "tool": tool } }))
}

/// An `orrery` hook at a step's end, with `input`.
fn acting(tool: &str, input: Json) -> Json {
    at(
        json!("step.finished"),
        json!({ "orrery": { "tool": tool, "input": input } }),
    )
}

/// An `mcp` hook that pages with `input`.
fn paging(event: &str, input: Json) -> Json {
    let handler = json!({ "server": "pager", "tool": "page", "input": input });
    at(json!(event), json!({ "mcp": handler }))
}

fn accepts(hook: &Json) -> bool {
    HOOK_DEFINITION_SCHEMA.accepts(hook)
}

fn refusals(hook: &Json) -> Vec<String> {
    let issues = issues(&HOOK_DEFINITION_SCHEMA, hook).into_iter();
    issues.map(|(path, message)| format!("{path}: {message}")).collect()
}

mod an_orrery_hook_is_refused_unless_its_tool_is_allowed {
    use super::*;

    #[test]
    fn a_run_tool_is_refused() {
        for tool in [
            "start_workflow",
            "submit_request",
            "continue_run",
            "resume_run",
            "reconcile_admission",
        ] {
            let refusals = refusals(&calling("step.finished", tool));
            assert_eq!(refusals.len(), 1, "{refusals:?}");
            let expected = "orrery.tool: an orrery hook calls only a read tool, or cancel_run or pause";
            assert!(refusals[0].starts_with(expected), "{tool}: {}", refusals[0]);
        }
    }

    #[test]
    fn a_mutate_or_message_tool_is_refused() {
        for tool in [
            "respond_to_approval",
            "revise_input",
            "publish_workflow_draft",
            "create_workflow_draft",
            "message_agent",
            "set_session_control",
        ] {
            assert!(!accepts(&calling("step.finished", tool)), "{tool}");
        }
    }

    #[test]
    fn pause_is_refused_until_the_registry_has_it_and_so_is_a_name_no_registry_has() {
        assert_eq!(
            refusals(&calling("step.finished", "pause")),
            ["orrery.tool: 'pause' is not in this daemon's operator registry yet"]
        );
        assert!(!accepts(&calling("step.finished", "drop_tables")));
    }

    #[test]
    fn a_read_tool_is_taken_anywhere_and_cancel_run_only_where_there_is_a_run() {
        assert!(accepts(&calling("daemon.started", "list_runs")));
        let events = json!(["step.finished", "tool.pre"]);
        assert!(accepts(&at(events, json!({ "orrery": { "tool": "cancel_run" } }))));
        for event in ["daemon.started", "plan.changed", "run.admit"] {
            let refusals = refusals(&calling(event, "cancel_run"));
            assert_eq!(refusals.len(), 1, "{refusals:?}");
            let expected = format!("cancel_run acts on the run that triggered the hook, and {event} has no run");
            assert!(refusals[0].contains(&expected), "{}", refusals[0]);
        }
    }

    #[test]
    fn a_hook_acts_only_on_the_run_that_triggered_it() {
        assert!(accepts(&acting(
            "list_steps",
            json!({ "runId": { "field": "run.id" } })
        )));
        for run_id in [
            json!("run_01JF8Z6W3K2M4N5P6Q7R8S9T0X"),
            json!({ "field": "run.rootRunId" }),
            json!({ "field": "step.id" }),
        ] {
            assert!(!accepts(&acting("cancel_run", json!({ "runId": run_id }))), "{run_id}");
        }
        assert!(!accepts(&acting(
            "list_runs",
            json!({ "parent": { "field": "run.rootRunId" } })
        )));
        // Orrery fills in the daemon targeted.
        assert!(!accepts(&acting("list_runs", json!({ "target": "x" }))));
    }
}

mod mcp_hooks_and_templates {
    use super::*;

    #[test]
    fn a_server_a_tool_and_a_template_of_literals_and_envelope_fields_are_taken() {
        let input = json!({ "run": { "field": "run.id" }, "severity": "high", "n": 2 });
        let hook = definition(&paging("run.finished", input));
        assert_eq!(hook_handler_kind(&hook), HookHandlerKind::Mcp);
    }

    #[test]
    fn a_literal_that_holds_a_reference_is_refused_and_so_is_a_payload_field() {
        for text in ["run ${run.id}", "{{payload.title}}"] {
            assert!(!accepts(&paging("run.finished", json!({ "text": text }))), "{text}");
        }
        let payload = json!({ "t": { "field": "payload.title" } });
        assert!(!accepts(&paging("tool.post", payload)));
    }

    #[test]
    fn a_field_the_event_never_has_is_refused() {
        let run = json!({ "r": { "field": "run.id" } });
        assert_eq!(
            refusals(&paging("daemon.started", run)),
            ["mcp.input.r: daemon.started has no run.id"]
        );
        let step = json!({ "s": { "field": "step.id" } });
        assert_eq!(
            refusals(&paging("run.finished", step)),
            ["mcp.input.s: run.finished has no step.id"]
        );
    }

    #[test]
    fn a_hook_names_exactly_one_handler() {
        let both = json!({ "mcp": { "server": "p", "tool": "t" }, "orrery": { "tool": "list_runs" } });
        let refusals = refusals(&at(json!("run.finished"), both));
        assert!(
            refusals.contains(&": name exactly one handler".to_owned()),
            "{refusals:?}"
        );
    }

    #[test]
    fn a_template_is_resolved_from_the_envelope_whole_or_says_which_field_is_missing() {
        let envelope = json!({ "hookId": "h", "run": { "id": "run_1" }, "step": { "attempt": 2 } });
        let resolve = |template: Json| {
            let template: HookTemplate = from_value(template).unwrap();
            resolve_hook_template(Some(&template), envelope.as_object().unwrap()).map(Json::Object)
        };
        let template = json!({ "r": { "field": "run.id" }, "a": { "field": "step.attempt" }, "lit": "x", "no": null });
        assert_eq!(
            resolve(template),
            Ok(json!({ "r": "run_1", "a": 2, "lit": "x", "no": null }))
        );
        let missing = resolve(json!({ "h": { "field": "step.hostId" } })).unwrap_err();
        assert_eq!(missing.as_str(), "step.hostId");
    }

    #[test]
    fn the_trust_hash_covers_the_server_or_tool_and_the_template() {
        let trusted = |handler: Json, server_definition: Option<&str>| {
            hook_trust_hash(HookTrustSubject {
                origin: &HookOrigin::Daemon,
                definition: &definition(&at(json!("run.finished"), handler)),
                program_digest: None,
                interpreter_path: None,
                server_definition,
            })
        };
        let page = |server: &str, tool: &str, a: &str| json!({ "mcp": { "server": server, "tool": tool, "input": { "a": a } } });
        let mcp = |server: &str, tool: &str, a: &str| trusted(page(server, tool, a), Some("m1:a")).unwrap();
        let base = mcp("pager", "page", "1");
        assert_eq!(mcp("pager", "page", "1"), base);
        assert_ne!(mcp("pager2", "page", "1"), base);
        assert_ne!(mcp("pager", "page2", "1"), base);
        assert_ne!(mcp("pager", "page", "2"), base);
        // What the server is counts too: an mcp hook is never trusted without it.
        assert_ne!(trusted(page("pager", "page", "1"), Some("m1:b")).unwrap(), base);
        let refused = trusted(page("pager", "page", "1"), None).unwrap_err();
        assert_eq!(
            refused.message(),
            "an mcp hook's trust covers its server's definition, and only an mcp hook has one"
        );
        let orrery = |tool: &str| trusted(json!({ "orrery": { "tool": tool } }), None).unwrap();
        assert_ne!(orrery("list_runs"), orrery("list_agents"));
    }

    #[tokio::test]
    async fn an_mcp_server_that_is_not_in_the_capability_catalog_is_refused_at_validation() {
        let page = || json!({ "id": "page", "event": "run.finished", "mcp": { "server": "pager", "tool": "page" } });
        let daemon = |servers: Json| {
            json!({
                "version": CONFIG_HOOKS_VERSION,
                "experimental": { "hooks": true },
                "capabilities": { "mcpServers": servers },
                "hooks": { "list": [page()] },
            })
        };
        let refused = issues(&ORRERY_CONFIG_SCHEMA, &daemon(json!({})));
        assert!(paths(&refused).contains(&"hooks.list[0].mcp.server"), "{refused:?}");
        let known = daemon(json!({ "pager": { "command": "/usr/local/bin/pager-mcp" } }));
        assert!(ORRERY_CONFIG_SCHEMA.accepts(&known));

        let config = json!({ "version": CONFIG_HOOKS_VERSION, "experimental": { "hooks": true } });
        let config = parse_orrery_config(&config).unwrap();
        let _on = only_features(&["hooks"]);
        let workflow = WORKFLOW_DEFINITION_SCHEMA.read(&json!({
            "id": "flow",
            "name": "Flow",
            "version": "1",
            "start": "start",
            "capabilities": { "hooks": true },
            "hooks": [page()],
            "nodes": { "start": { "type": "start" }, "done": { "type": "end" } },
            "edges": [{ "from": "start", "to": "done" }],
        }));
        let workflow = workflow.unwrap();
        let workflows = [&workflow];
        let input = HookLoadInput::new(&config, &workflows, "/tmp");
        let found = hook_load_issues(&input).await.unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, "workflows.flow.hooks[0].mcp.server");
        assert!(found[0].message.contains("capability catalog"), "{}", found[0].message);
    }
}

#[test]
fn an_action_is_told_apart_as_a_hooks_or_a_coordinators() {
    let hook = json!({ "hook": "daemon/stop-on-fail", "delivery": "hd_0123456789ABCDEFGHJKMNPQRS" });
    let coordinator = json!({ "coordinator": "thr_0123456789ABCDEFGHJKMNPQRS", "action": "ca_1" });
    let read = |via: &Json| ACTOR_VIA_SCHEMA.read::<ActorVia>(via).unwrap();
    assert_eq!(to_value(&read(&hook)), hook);
    assert_eq!(to_value(&read(&coordinator)), coordinator);
    assert!(matches!(read(&hook), ActorVia::HookVia(_)));
    assert!(matches!(read(&coordinator), ActorVia::CoordinatorVia(_)));
    let actor = json!({ "principalId": "owner", "via": hook });
    assert_eq!(RUN_ACTOR_SCHEMA.parse(&actor).unwrap(), actor);
    let bad = json!({ "hook": "not a ref", "delivery": "x" });
    assert!(!ACTOR_VIA_SCHEMA.accepts(&bad));
}
