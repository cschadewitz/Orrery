//! The hook contract's pure functions against what the TypeScript answers (`rust/vectors/hooks/contract`),
//! and the checks of packages/core/test/hooks-contract-1931.test.ts that are about them.

use orrery_base::{Json, OrreryError, json};
use orrery_core::hooks::*;
use orrery_js::json::{stringify, to_value};
use orrery_vectors::{Answer, load};

fn answer(result: Result<Json, OrreryError>) -> Answer {
    match result {
        Ok(value) => Answer::Output(stringify(&value)),
        Err(error) => Answer::error(None, error.message(), None),
    }
}

fn presence(value: HookContextPresence) -> &'static str {
    match value {
        HookContextPresence::Required => "required",
        HookContextPresence::Optional => "optional",
        HookContextPresence::Absent => "absent",
    }
}

fn flavour(platform: &str) -> PathFlavour {
    if platform == "win32" {
        PathFlavour::Win32
    } else {
        PathFlavour::Posix
    }
}

fn origin(value: &Json) -> HookOrigin {
    let text = |key: &str| value[key].as_str().unwrap().to_owned();
    match value["scope"].as_str().unwrap() {
        "daemon" => HookOrigin::Daemon,
        "workflow" => HookOrigin::Workflow {
            workflow_id: text("workflowId"),
        },
        _ => HookOrigin::Node {
            workflow_id: text("workflowId"),
            node_id: text("nodeId"),
        },
    }
}

fn origin_json(origin: &HookOrigin) -> Json {
    let mut value = json!({ "scope": origin.scope() });
    if let Some(id) = origin.workflow_id() {
        value["workflowId"] = json!(id);
    }
    if let Some(id) = origin.node_id() {
        value["nodeId"] = json!(id);
    }
    value
}

fn issues_json(issues: &[PathIssue]) -> Json {
    issues
        .iter()
        .map(|issue| json!({ "path": path_json(&issue.path), "message": issue.message }))
        .collect()
}

fn path_json(path: &[PathSegment]) -> Json {
    path.iter()
        .map(|segment| match segment {
            PathSegment::Key(key) => json!(key),
            PathSegment::Index(index) => json!(index),
        })
        .collect()
}

#[test]
fn every_event_has_its_kind_bounds_context_and_decisions() {
    load("hooks/contract.events").check(|case| {
        let event: HookEventName = case.input();
        let timeout = hook_timeout_seconds(event);
        let context = hook_event_context(event);
        Answer::Output(stringify(&json!({
            "gate": is_hook_gate_event(event),
            "fixed": is_hook_fixed_event(event),
            "timeout": { "default": timeout.default, "max": timeout.max },
            "context": { "run": presence(context.run), "step": presence(context.step) },
            "order": hook_decision_order(event),
            "strongest": strongest_hook_decision(event),
            "failure": [
                hook_failure_decision(event, None),
                hook_failure_decision(event, Some(HookOnFailure::Block)),
                hook_failure_decision(event, Some(HookOnFailure::Continue)),
            ],
            "hasRun": hook_event_has_run(event),
            "scopes": HookScope::ALL.iter().filter(|scope| hook_scope_sees_event(**scope, event)).collect::<Vec<_>>(),
            "fields": HookTemplateField::ALL.iter().map(|field| match hook_template_field_presence(event, *field) {
                HookTemplateFieldPresence::Always => "always",
                HookTemplateFieldPresence::Sometimes => "sometimes",
                HookTemplateFieldPresence::Never => "never",
            }).collect::<Vec<_>>(),
        })))
    });
}

#[test]
fn the_catalogue_is_the_typescript_catalogue_in_its_order() {
    let events: Vec<String> = load("hooks/contract.events")
        .cases()
        .iter()
        .map(|case| case.name.clone())
        .collect();
    assert_eq!(
        events,
        HOOK_EVENTS.iter().map(|event| event.as_str()).collect::<Vec<_>>()
    );
    assert_eq!(HOOK_GATE_EVENTS.len(), 7);
    assert_eq!(HOOK_EVENTS[..7], HOOK_GATE_EVENTS);
    assert!(HookDecisionValue::parse("allow").is_none());
}

#[test]
fn reserved_prefixes_are_held_for_other_features() {
    for event in HOOK_EVENTS {
        assert!(!is_reserved_lifecycle_event_name(event.as_str()));
    }
    for name in RESERVED_LIFECYCLE_EVENT_NAMES {
        assert!(is_reserved_lifecycle_event_name(name));
        assert!(HookEventName::parse(name).is_none());
        assert!(
            hook_events_problem(Some(&json!(["step.pre", name])))
                .unwrap()
                .contains("reserved for another feature's events")
        );
    }
    assert_eq!(hook_events_problem(Some(&json!(["step.pre", "run.finished"]))), None);
    assert_eq!(hook_events_problem(Some(&json!([]))), None);
    load("hooks/contract.problem").check(|case| Answer::json(&hook_event_name_problem(Some(&case.input::<Json>()))));
}

#[test]
fn strictest_is_the_join_of_each_events_decisions() {
    load("hooks/contract.strictest").check(|case| {
        let event: HookEventName = case.input();
        let value = |result: Result<Json, OrreryError>| result.unwrap_or_else(|error| json!(error.message()));
        let mut out = vec![json!(strictest(event, []).unwrap())];
        for a in HookDecisionValue::ALL {
            for b in HookDecisionValue::ALL {
                out.push(json!([
                    value(strictest(event, [*a, *b]).map(|decision| json!(decision))),
                    value(at_least_as_strict(event, *a, *b).map(Json::Bool)),
                ]));
            }
        }
        Answer::Output(stringify(&out))
    });
    for event in HOOK_EVENTS {
        for a in hook_decision_order(*event) {
            for b in hook_decision_order(*event) {
                for c in hook_decision_order(*event) {
                    let join = |list: &[HookDecisionValue]| strictest(*event, list.iter().copied()).unwrap();
                    assert_eq!(join(&[join(&[*a, *b]), *c]), join(&[*a, join(&[*b, *c])]));
                    assert_eq!(join(&[*a, *b, *c]), join(&[join(&[*a, *b]), *c]));
                }
            }
        }
    }
}

#[test]
fn canonical_json_is_the_same_bytes() {
    load("hooks/contract.canonical").check(|case| Answer::json(&canonical_hook_json(&case.input::<Json>())));
}

#[test]
fn definitions_read_and_write_back_and_name_their_secrets() {
    load("hooks/contract.definition").check(|case| {
        let definition: HookDefinition = case.input();
        assert_eq!(
            canonical_hook_json(&to_value(&definition)),
            canonical_hook_json(&case.input::<Json>())
        );
        let secrets: Json = hook_secret_refs(&definition)
            .iter()
            .map(|found| json!({ "path": path_json(&found.path), "secret": found.secret }))
            .collect();
        Answer::Output(stringify(
            &json!({ "kind": hook_handler_kind(&definition), "secrets": secrets }),
        ))
    });
}

#[test]
fn references_paths_and_words() {
    load("hooks/contract.ref").check(|case| {
        let text: String = case.input();
        match parse_hook_ref(&text) {
            Some((origin, id)) => {
                assert_eq!(hook_ref(&origin, &id), text);
                Answer::Output(stringify(&json!({ "origin": origin_json(&origin), "id": id })))
            }
            None => Answer::undefined(),
        }
    });
    load("hooks/contract.path").check(|case| {
        let path: Vec<Json> = case.input();
        let path: Vec<PathSegment> = path
            .iter()
            .map(|segment| match segment {
                Json::String(key) => key.as_str().into(),
                index => PathSegment::Index(index.as_u64().unwrap() as usize),
            })
            .collect();
        Answer::json(&format_hook_issue_path(&path))
    });
    load("hooks/contract.word").check(|case| {
        let input: Json = case.input();
        let variables = hook_command_variables(
            input["dir"].as_str().unwrap(),
            flavour(input["platform"].as_str().unwrap()),
        );
        answer(expand_hook_word(input["word"].as_str().unwrap(), &variables).map(Json::String))
    });
    // Many unclosed references are scanned once.
    let variables = hook_command_variables("/c", PathFlavour::Posix);
    let word = format!("${{{{${{{}", "${{|".repeat(50_000));
    assert!(expand_hook_word(&word, &variables).unwrap().contains("${{|"));
}

#[test]
fn tool_handlers() {
    load("hooks/contract.orrery").check(|case| {
        let tool: String = case.input();
        let mut out = json!({});
        if let Some(kind) = hook_orrery_tool_kind(&tool) {
            out["kind"] = json!(match kind {
                HookOrreryToolKind::Read => "read",
                HookOrreryToolKind::Run => "run",
            });
        }
        if let Some(refusal) = hook_orrery_tool_refusal(&tool) {
            out["refusal"] = json!(refusal);
        }
        Answer::Output(stringify(&out))
    });
    load("hooks/contract.handler").check(|case| {
        let input: Json = case.input();
        let events: Vec<HookEventName> = orrery_js::json::from_value(input["events"].clone()).unwrap();
        let value = input["handler"]["value"].clone();
        let issues = if input["handler"]["kind"] == "mcp" {
            hook_tool_handler_issues(
                &events,
                HookToolHandler::Mcp(&orrery_js::json::from_value(value).unwrap()),
            )
        } else {
            hook_tool_handler_issues(
                &events,
                HookToolHandler::Orrery(&orrery_js::json::from_value(value).unwrap()),
            )
        };
        Answer::Output(stringify(&issues_json(&issues)))
    });
    load("hooks/contract.template").check(|case| {
        let input: Json = case.input();
        let template: Option<HookTemplate> = input
            .get("template")
            .map(|template| orrery_js::json::from_value(template.clone()).unwrap());
        Answer::Output(stringify(
            &match resolve_hook_template(template.as_ref(), input["envelope"].as_object().unwrap()) {
                Ok(input) => json!({ "ok": true, "input": input }),
                Err(field) => json!({ "ok": false, "field": field }),
            },
        ))
    });
}

#[test]
fn trust_documents_and_hashes_are_the_same_bytes() {
    load("hooks/contract.trust").check(|case| {
        let input: Json = case.input();
        let definition: HookDefinition = orrery_js::json::from_value(input["definition"].clone()).unwrap();
        let origin = origin(&input["origin"]);
        let subject = HookTrustSubject {
            origin: &origin,
            definition: &definition,
            program_digest: input["programDigest"].as_str(),
            interpreter_path: input["interpreterPath"].as_str(),
            server_definition: input["serverDefinition"].as_str(),
        };
        answer(
            hook_trust_document(subject)
                .map(|document| json!({ "document": document, "hash": hook_trust_hash(subject).unwrap() })),
        )
    });
}

#[test]
fn urls_are_allowed_as_the_url_standard_writes_them() {
    load("hooks/contract.url").check(|case| {
        let input: Json = case.input();
        let allowed: Option<Vec<String>> = orrery_js::json::from_value(input["allowed"].clone()).unwrap();
        let refusal = hook_http_url_refusal(input["url"].as_str().unwrap(), allowed.as_deref());
        Answer::Output(stringify(&match refusal {
            None => Json::Null,
            Some(refusal) => json!({ "refusal": refusal, "message": hook_http_url_message(refusal) }),
        }))
    });
    load("hooks/contract.loopback").check(|case| {
        let text: String = case.input();
        Answer::Output(stringify(&json!([
            is_hook_loopback_host(&text),
            is_hook_loopback_address(Some(&text))
        ])))
    });
    assert!(!is_hook_loopback_address(None));
}

#[test]
fn containment_is_by_whole_path_component() {
    load("hooks/contract.contains").check(|case| {
        let input: Json = case.input();
        let text = |key: &str| input[key].as_str().unwrap();
        Answer::json(&hook_path_contains(
            text("root"),
            text("child"),
            hook_path_rules(text("platform")),
        ))
    });
}
