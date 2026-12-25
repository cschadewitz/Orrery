//! `hooks-contract-1931.test.ts` (#1931): the flag, and the matchers, definitions, envelopes and lifecycle
//! events as their schemas take them. The contract's pure functions are in `contract`, the decisions in
//! `decision`.

use orrery_base::{Json, json};
use orrery_core::features::{FEATURES, FeatureContext, FeatureStage, OptIns, feature_enabled_in};
use orrery_core::hooks::*;
use orrery_model::{
    HOOK_DEFINITION_SCHEMA, HOOK_ENVELOPE_SCHEMA, HOOK_ENVELOPE_SCHEMAS, HOOK_EVENT_NAME_SCHEMA,
    HOOK_FULL_PAYLOAD_SCHEMAS, HOOK_MATCH_SCHEMAS, HOOK_PAYLOAD_SCHEMAS, HOOK_SUMMARY_PAYLOAD_SCHEMAS, HookMemoryKind,
    HookMemoryLevel, HookMemoryOwner, HookMemoryPlace, HookPermissionBasis, LIFECYCLE_EVENT_SCHEMA, MEMORY_KIND_SCHEMA,
    MEMORY_LEVEL_SCHEMA, MEMORY_OWNER_SCHEMA, MEMORY_PLACE_SCHEMA, ORRERY_EVENT_SCHEMA,
};
use orrery_schema::{Kind, Schema, SchemaTable};

use crate::support::*;

fn of(table: &SchemaTable, event: &str) -> Schema {
    table.get(event).unwrap()
}

#[test]
fn the_flag_is_experimental_off_by_default_and_on_only_by_an_owners_opt_in_with_a_warning() {
    let flag = FEATURES.iter().find(|flag| flag.name == HOOKS_FLAG).unwrap();
    assert_eq!((flag.stage, flag.issue), (FeatureStage::Experimental, 1950));
    let warning = flag.warning.unwrap();
    assert!(warning.starts_with("Hooks are experimental."), "{warning}");
    assert!(warning.contains("daemon's own account and outside any agent sandbox"));
    assert!(warning.contains("only make Orrery's decision stricter"));

    let none = OptIns::new();
    let on = |variable: &str, value: &str, opt_ins: &OptIns| {
        let env = |name: &str| (name == variable).then(|| value.to_owned());
        feature_enabled_in(
            HOOKS_FLAG,
            &FeatureContext {
                env: Some(&env),
                opt_ins: Some(opt_ins),
            },
        )
    };
    assert!(!on("", "", &none));
    assert!(on("ORRERY_EXPERIMENTAL", "hooks", &none));
    assert!(on("", "", &OptIns::from([(HOOKS_FLAG.to_owned(), true)])));
    // The incubating switch does not reach it, not even `all`; nor does `all` as an opt-in.
    assert!(!on("ORRERY_INCUBATING", "hooks", &none));
    assert!(!on("ORRERY_INCUBATING", "all", &none));
    assert!(!on("ORRERY_EXPERIMENTAL", "all", &none));
}

mod the_event_catalogue {
    use super::*;

    #[test]
    fn it_has_seven_gates_and_twenty_one_observe_events_each_once() {
        let gates = HOOK_EVENTS.iter().filter(|event| is_hook_gate_event(**event)).count();
        assert_eq!((gates, HOOK_EVENTS.len() - gates), (7, 21));
        let names: std::collections::HashSet<_> = HOOK_EVENTS.iter().collect();
        assert_eq!(names.len(), HOOK_EVENTS.len());
        assert_eq!(
            HOOK_FIXED_EVENTS.map(HookEventName::as_str),
            ["tool.pre", "permission.request"]
        );
    }

    #[test]
    fn a_name_under_a_reserved_prefix_is_refused_as_another_features() {
        for name in RESERVED_LIFECYCLE_EVENT_NAMES {
            let prefixes = RESERVED_LIFECYCLE_EVENT_PREFIXES;
            assert!(prefixes.iter().any(|prefix| name.starts_with(prefix)), "{name}");
            let said = messages(&HOOK_EVENT_NAME_SCHEMA, &json!(name));
            assert!(said.contains("reserved for another feature's events"), "{name}: {said}");
        }
        assert!(messages(&HOOK_EVENT_NAME_SCHEMA, &json!("peer.anything")).contains("reserved"));
        assert!(messages(&HOOK_EVENT_NAME_SCHEMA, &json!("run.done")).contains("not a hook event"));
    }
}

mod matchers {
    use super::*;

    fn takes(event: &str, value: Json) -> bool {
        of(&HOOK_MATCH_SCHEMAS, event).accepts(&value)
    }

    #[test]
    fn exact_strings_lists_and_globs_are_accepted() {
        for value in [
            json!({ "tool": "Bash" }),
            json!({ "tool": ["Bash", "Edit"] }),
            json!({ "tool": "*psql*", "kind": "execute" }),
            json!({ "tool": "mcp__github__*" }),
            json!({}),
        ] {
            assert!(takes("tool.pre", value.clone()), "{value}");
        }
        // `.` is literal, so `.*` is a glob: a dot, then anything.
        assert!(takes("artifact.recorded", json!({ "name": "report.*" })));
    }

    #[test]
    fn a_regular_expression_is_refused() {
        for pattern in [
            "^Bash$",
            "Bash|Edit",
            "mcp__.+",
            "(Bash)",
            "[BE]dit",
            "Ba{2}sh",
            "Bash?",
            "\\w+",
            "a$",
        ] {
            let said = messages(&of(&HOOK_MATCH_SCHEMAS, "tool.pre"), &json!({ "tool": pattern }));
            assert!(
                said.contains("regular expressions are not supported"),
                "{pattern}: {said}"
            );
            assert!(!takes("tool.pre", json!({ "tool": ["Bash", pattern] })), "{pattern}");
        }
    }

    #[test]
    fn empty_patterns_empty_lists_and_fields_the_event_does_not_have_are_refused() {
        for (event, value) in [
            ("tool.pre", json!({ "tool": "" })),
            ("tool.pre", json!({ "tool": [] })),
            ("tool.pre", json!({ "outcome": "failure" })),
            ("permission.request", json!({ "decision": "ask" })),
            ("config.applied", json!({ "workflow": "x" })),
        ] {
            assert!(!takes(event, value.clone()), "{event} {value}");
        }
    }

    #[test]
    fn a_value_of_a_fixed_set_is_matched_exactly_without_globs() {
        assert!(takes("run.finished", json!({ "outcome": ["failure", "cancelled"] })));
        assert!(!takes("run.finished", json!({ "outcome": "fail*" })));
        assert!(!takes("run.finished", json!({ "outcome": "failed" })));
        assert!(takes("prompt.pre", json!({ "followUp": true })));
        assert!(!takes("prompt.pre", json!({ "followUp": "true" })));
    }
}

mod definitions {
    use super::*;

    fn command() -> Json {
        json!({ "program": "${ORRERY_HOOKS_DIR}/deny-prod.mjs", "interpreter": "node" })
    }

    /// A hook at `event` with `rest`.
    fn at(event: Json, rest: Json) -> Json {
        with(&json!({ "id": "a", "event": event }), rest)
    }

    /// `at`, with a command.
    fn running(event: Json, rest: Json) -> Json {
        at(event, with(&json!({ "command": command() }), rest))
    }

    /// A hook at `run.started` with `command` and `rest`.
    fn started(command: Json, rest: Json) -> Json {
        at(json!("run.started"), with(&json!({ "command": command }), rest))
    }

    #[track_caller]
    fn accepted(hook: &Json) {
        assert_eq!(issues(&HOOK_DEFINITION_SCHEMA, hook), [], "{hook}");
    }

    #[track_caller]
    fn refused(hook: &Json) {
        assert!(!HOOK_DEFINITION_SCHEMA.accepts(hook), "{hook}");
    }

    #[track_caller]
    fn refused_with(hook: &Json, text: &str) {
        let said = messages(&HOOK_DEFINITION_SCHEMA, hook);
        assert!(said.contains(text), "{hook}: {said}");
    }

    #[test]
    fn the_documented_examples_are_accepted() {
        for hook in [
            json!({
                "id": "notify-failures",
                "event": "run.finished",
                "match": { "outcome": ["failure", "cancelled"] },
                "http": { "url": "https://hooks.example.com/orrery", "signingKey": { "secret": "hook-signing" } },
                "timeout": 10,
            }),
            json!({
                "id": "no-prod-psql",
                "event": "tool.pre",
                "match": { "kind": "execute", "tool": "*psql*" },
                "command": command(),
                "timeout": 5,
            }),
            json!({
                "id": "page-on-ask",
                "event": "input.opened",
                "match": { "kind": "permission" },
                "command": { "program": "${ORRERY_HOOKS_DIR}/page.sh" },
                "env": { "PAGER_TOKEN": { "secret": "pager-token" } },
            }),
            json!({
                "id": "review-needs-tests",
                "event": "step.completing",
                "match": { "node": "review", "artifactKind": "review" },
                "command": { "program": "${ORRERY_HOOKS_DIR}/review-has-tests.py", "interpreter": "python3" },
                "onFailure": "continue",
            }),
            json!({
                "id": "build-context",
                "event": "prompt.pre",
                "command": { "program": "${ORRERY_HOOKS_DIR}/build-context.sh" },
            }),
        ] {
            accepted(&hook);
        }
    }

    #[test]
    fn a_hook_has_exactly_one_handler_of_the_kinds_this_version_defines() {
        let handled = |handler| at(json!("run.started"), handler);
        refused_with(&handled(json!({})), "needs a handler");
        let both = json!({ "command": command(), "http": { "url": "https://example.com/" } });
        refused_with(&handled(both), "exactly one handler");
        accepted(&handled(json!({ "mcp": { "server": "x", "tool": "y" } })));
        refused(&handled(json!({ "orrery": { "tool": "notify_user" } })));
        refused(&handled(json!({ "sql": { "query": "x" } })));
    }

    #[test]
    fn on_failure_is_refused_on_the_fixed_gates_and_on_observe_events() {
        let failing = |event: &str, on: &str| running(json!(event), json!({ "onFailure": on }));
        refused_with(&failing("tool.pre", "continue"), "fixed");
        refused_with(&failing("permission.request", "block"), "fixed");
        refused_with(&failing("run.finished", "continue"), "observe");
        accepted(&failing("step.pre", "continue"));
    }

    #[test]
    fn the_timeout_is_bounded_by_every_named_event() {
        let within = |event: Json, seconds: Json| running(event, json!({ "timeout": seconds }));
        accepted(&within(json!("tool.pre"), json!(30)));
        refused_with(&within(json!("tool.pre"), json!(31)), "at most 30 seconds");
        refused(&within(json!(["step.pre", "tool.pre"]), json!(60)));
        refused(&within(json!("step.pre"), json!(601)));
        refused(&within(json!("step.pre"), json!(1.5)));
    }

    #[test]
    fn the_matcher_is_checked_against_every_named_event_and_reserved_or_repeated_events_are_refused() {
        let steps = || json!(["step.pre", "prompt.pre"]);
        accepted(&running(steps(), json!({ "match": { "node": "build" } })));
        refused(&running(steps(), json!({ "match": { "followUp": true } })));
        refused(&running(json!("tool.pre"), json!({ "match": { "tool": "^psql$" } })));
        refused_with(&running(json!("peer.message.admitted"), json!({})), "reserved");
        refused_with(&running(json!(["step.pre", "effect.settled"]), json!({})), "reserved");
        refused_with(&running(json!("run.done"), json!({})), "not a hook event");
        refused(&running(json!([]), json!({})));
        refused_with(&running(json!(["step.pre", "step.pre"]), json!({})), "named twice");
    }

    #[test]
    fn required_coverage_is_for_tool_pre_only() {
        let required = || json!({ "coverage": "required" });
        accepted(&running(json!("tool.pre"), required()));
        refused(&running(json!("permission.request"), required()));
    }

    #[test]
    fn a_command_word_interpolates_nothing_but_the_two_hook_directories() {
        let given = |arg: &str| started(with(&command(), json!({ "args": [arg] })), json!({}));
        refused(&given("${ORRERY_RUN_ID}"));
        refused(&started(json!({ "program": "${HOME}/x.sh" }), json!({})));
        accepted(&given("${ORRERY_CONFIG_DIR}/x"));
        refused(&given("${ORRERY_HOOKS_DIR"));
    }

    #[test]
    fn a_program_is_absolute_its_interpreter_a_name_or_absolute_and_a_windows_script_names_its_shell() {
        let program = |path: &str, shell: Option<&str>| {
            let mut command = json!({ "program": path });
            if let Some(shell) = shell {
                command["shell"] = json!(shell);
            }
            started(command, json!({}))
        };
        refused(&program("hooks/x.sh", None));
        accepted(&program("/opt/hooks/x.sh", None));
        accepted(&program("C:\\hooks\\x.cmd", Some("cmd")));
        refused(&started(
            with(&command(), json!({ "interpreter": "./node" })),
            json!({}),
        ));
        refused(&started(with(&command(), json!({ "shell": "bash" })), json!({})));
        refused(&program("C:\\hooks\\x.bat", None));
        accepted(&program("C:\\hooks\\x.BAT", Some("cmd")));
        refused(&program("C:\\hooks\\x.cmd", Some("bash")));
        refused(&program("${ORRERY_HOOKS_DIR}/x.ps1", None));
        accepted(&program("${ORRERY_HOOKS_DIR}/x.ps1", Some("pwsh")));
        accepted(&program("${ORRERY_HOOKS_DIR}/x.sh", Some("sh")));
    }

    #[test]
    fn orrerys_own_variables_and_headers_and_ids_that_are_not_kebab_case_are_refused() {
        let given = |env: Json| started(command(), json!({ "env": env }));
        refused(&given(json!({ "ORRERY_RUN_ID": "x" })));
        refused(&given(json!({ "orrery_x": "x" })));
        accepted(&given(json!({ "REGION": "eu" })));
        let http = |http: Json| at(json!("run.started"), json!({ "http": http }));
        let sending = |headers: Json| http(json!({ "url": "https://example.com/hook", "headers": headers }));
        refused(&sending(json!({ "Orrery-Signature": "x" })));
        accepted(&sending(json!({ "Authorization": { "secret": "t" } })));
        refused(&http(json!({ "url": "ftp://example.com/" })));
        refused(&started(command(), json!({ "id": "No_Prod" })));
    }
}

mod envelopes {
    use super::*;

    #[test]
    fn there_is_a_golden_envelope_for_exactly_the_catalogues_events() {
        let files = json_files("packages/core/test/fixtures/hooks");
        let mut events: Vec<String> = HOOK_EVENTS.iter().map(|event| format!("{event}.json")).collect();
        events.sort();
        assert_eq!(files, events);
    }

    #[test]
    fn each_golden_envelope_is_read_unchanged_as_version_1() {
        for event in HOOK_EVENTS {
            let envelope = golden(event.as_str());
            assert_eq!(HOOK_ENVELOPE_SCHEMA.parse(&envelope).unwrap(), envelope, "{event}");
            let own = of(&HOOK_ENVELOPE_SCHEMAS, event.as_str());
            assert_eq!(own.parse(&envelope).unwrap(), envelope, "{event}");
            let context = hook_event_context(*event);
            for (part, presence) in [("run", context.run), ("step", context.step)] {
                let there = envelope.get(part).is_some();
                match presence {
                    HookContextPresence::Required => assert!(there, "{event}: {part}"),
                    HookContextPresence::Absent => assert!(!there, "{event}: {part}"),
                    HookContextPresence::Optional => {}
                }
            }
        }
    }

    #[test]
    fn a_field_the_contract_does_not_list_is_refused_anywhere() {
        for event in HOOK_EVENTS {
            let envelope = golden(event.as_str());
            for extra in [
                edited(&envelope, |envelope| envelope["config"] = json!("hooks: []")),
                edited(&envelope, |envelope| envelope["payload"]["token"] = json!("secret")),
                edited(&envelope, |envelope| {
                    envelope["daemon"]["credentialId"] = json!("cred_1")
                }),
                edited(&envelope, |envelope| envelope["version"] = json!(2)),
                edited(&envelope, |envelope| envelope["payloadMode"] = json!("metadata")),
            ] {
                assert!(!HOOK_ENVELOPE_SCHEMA.accepts(&extra), "{extra}");
            }
        }
    }

    #[test]
    fn an_envelope_has_the_run_and_the_step_its_event_requires_and_none_its_event_has_none_of() {
        for part in ["run", "step"] {
            let without = edited(&golden("tool.pre"), |envelope| {
                envelope.as_object_mut().unwrap().shift_remove(part);
            });
            assert!(!HOOK_ENVELOPE_SCHEMA.accepts(&without), "{part}");
        }
        let run = golden("tool.pre")["run"].take();
        let daemon = with(&golden("daemon.started"), json!({ "run": run }));
        assert!(!HOOK_ENVELOPE_SCHEMA.accepts(&daemon));
    }

    #[test]
    fn a_prompt_is_its_length_and_digest_with_text_only_in_a_full_payload() {
        let prompt = golden("prompt.pre");
        assert_eq!(prompt["payloadMode"], "summary");
        assert!(prompt["payload"]["prompt"].get("text").is_none());
        let digest = format!("sha256:{}", "0".repeat(64));
        let payload = json!({ "followUp": 0, "prompt": { "length": 2, "digest": digest, "text": "hi" } });
        let with_text = with(&prompt, json!({ "payload": payload }));
        assert!(!HOOK_ENVELOPE_SCHEMA.accepts(&with_text));
        let full = with(&with_text, json!({ "payloadMode": "full" }));
        assert!(HOOK_ENVELOPE_SCHEMA.accepts(&full));
    }
}

mod lifecycle_events {
    use super::*;

    /// The golden envelope of `event` as a lifecycle event. An artifact's has the store's digest, which
    /// is never in a golden envelope.
    fn lifecycle(event: &str) -> Json {
        let mut envelope = golden(event);
        let mut whole = json!({ "version": 1, "name": event, "at": envelope["at"] });
        for (part, id) in [("run", "runId"), ("step", "stepRunId")] {
            if let Some(part) = envelope.get(part) {
                whole[id] = part["id"].clone();
            }
        }
        whole["payload"] = envelope["payload"].take();
        if event == "artifact.recorded" {
            whole["payload"]["digest"] = json!(format!("sha256:{}", "c".repeat(64)));
        }
        whole
    }

    #[test]
    fn each_event_is_read_as_version_1_with_the_envelopes_payload() {
        for event in HOOK_EVENTS {
            let lifecycle = lifecycle(event.as_str());
            assert_eq!(LIFECYCLE_EVENT_SCHEMA.parse(&lifecycle).unwrap(), lifecycle);
        }
    }

    #[test]
    fn a_recorded_artifact_has_the_stores_digest_which_an_envelope_may_leave_out() {
        const EVENT: &str = "artifact.recorded";
        let without_digest = edited(&lifecycle(EVENT), |event| {
            event["payload"].as_object_mut().unwrap().shift_remove("digest");
        });
        assert!(!LIFECYCLE_EVENT_SCHEMA.accepts(&without_digest));
        let payload = &without_digest["payload"];
        assert!(!of(&HOOK_PAYLOAD_SCHEMAS, EVENT).accepts(payload));
        assert!(of(&HOOK_FULL_PAYLOAD_SCHEMAS, EVENT).accepts(payload));
        assert!(of(&HOOK_SUMMARY_PAYLOAD_SCHEMAS, EVENT).accepts(payload));
        let envelope = golden(EVENT);
        assert!(envelope["payload"].get("digest").is_none());
        for mode in ["summary", "full"] {
            let envelope = with(&envelope, json!({ "payloadMode": mode }));
            assert!(HOOK_ENVELOPE_SCHEMA.accepts(&envelope), "{mode}");
        }
    }

    #[test]
    fn reserved_names_unknown_versions_and_unknown_fields_are_refused() {
        let base = lifecycle("run.started");
        let names = RESERVED_LIFECYCLE_EVENT_NAMES
            .iter()
            .map(|name| json!({ "name": name }));
        let others = [
            json!({ "version": 2 }),
            json!({ "stepRunId": "step_1" }),
            json!({ "cursor": 1 }),
        ];
        for change in names.chain(others) {
            assert!(
                !LIFECYCLE_EVENT_SCHEMA.accepts(&with(&base, change.clone())),
                "{change}"
            );
        }
    }
}

mod payload_vocabularies {
    use super::*;

    /// The values of an enum, inside what wraps it.
    fn options(schema: &Schema) -> Vec<Json> {
        match &schema.node().kind {
            Kind::Enum(values) => values.clone(),
            Kind::Optional(of) => options(of),
            other => panic!("{other:?}"),
        }
    }

    /// The `kind` of each of a tagged union's schemas.
    fn kinds(schema: &Schema) -> Vec<Json> {
        let (Kind::Tagged { of, .. } | Kind::Union(of)) = &schema.node().kind else {
            panic!("{:?}", schema.node().kind);
        };
        let kind = |option: &Schema| match &option.field("kind").unwrap().node().kind {
            Kind::Literal(values) => values[0].clone(),
            other => panic!("{other:?}"),
        };
        of.iter().map(kind).collect()
    }

    #[test]
    fn the_permission_bases_are_those_of_an_agents_permission_event() {
        let (Kind::Tagged { of, .. } | Kind::Union(of)) = &ORRERY_EVENT_SCHEMA.node().kind else {
            panic!("the event is a union");
        };
        let named = |event: &&Schema| match &event.field("type").unwrap().node().kind {
            Kind::Literal(values) => values[0] == "agent.permission",
            _ => false,
        };
        let payload = of.iter().find(named).unwrap().field("payload").unwrap();
        let basis = payload.field("rule").unwrap().field("basis").unwrap();
        let bases: Vec<Json> = HookPermissionBasis::ALL
            .iter()
            .map(|basis| json!(basis.as_str()))
            .collect();
        assert_eq!(options(basis), bases);
    }

    #[test]
    fn memory_kinds_levels_owners_and_places_are_spelled_as_project_memory_spells_them() {
        let spelled = |names: Vec<&str>| names.into_iter().map(|name| json!(name)).collect::<Vec<Json>>();
        let kind = HookMemoryKind::ALL.iter().map(|kind| kind.as_str()).collect();
        assert_eq!(spelled(kind), options(&MEMORY_KIND_SCHEMA));
        let level = HookMemoryLevel::ALL.iter().map(|level| level.as_str()).collect();
        assert_eq!(spelled(level), options(&MEMORY_LEVEL_SCHEMA));
        let owner = HookMemoryOwner::ALL.iter().map(|owner| owner.as_str()).collect();
        assert_eq!(spelled(owner), kinds(&MEMORY_OWNER_SCHEMA));
        let place = HookMemoryPlace::ALL.iter().map(|place| place.as_str()).collect();
        assert_eq!(spelled(place), kinds(&MEMORY_PLACE_SCHEMA));
    }
}
