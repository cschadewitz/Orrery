//! `hooks-config-1933.test.ts` (#1933): hooks in `orrery.config.yaml`, in workflows and on nodes; the
//! configuration's version, the workflow's marker and the flag; what each scope refuses. The hooks a run
//! uses are in `loaded`, and the references in `contract`.
//!
//! A configuration is checked by its own opt-ins and the environment, so with the flag on each file here
//! opts in itself. The environment's opt-in is checked in a process of its own.

use std::fs;
use std::process::Command;

use orrery_base::{Json, json};
use orrery_core::config::parse_orrery_config;
use orrery_core::features::only_features;
use orrery_core::hooks::*;
use orrery_core::workflow::parse_workflow_document;
use orrery_js::json::to_value;
use orrery_model::{
    CAPABILITY_SCOPE_SCHEMA, CONFIG_HOOKS_VERSION, ORRERY_CONFIG_SCHEMA, OrreryConfig, WORKFLOW_DEFINITION_SCHEMA,
};
use orrery_schema::{Kind, Schema};

use crate::support::*;

fn notify() -> Json {
    json!({
        "id": "notify-failures",
        "event": "run.finished",
        "match": { "outcome": ["failure", "cancelled"] },
        "http": { "url": "https://hooks.example.com/orrery", "signingKey": { "secret": "hook-signing" } },
        "timeout": 10,
    })
}

fn deny_psql() -> Json {
    json!({
        "id": "no-prod-psql",
        "event": "tool.pre",
        "match": { "kind": "execute", "tool": "*psql*" },
        "command": { "program": "${ORRERY_HOOKS_DIR}/deny-prod.mjs", "interpreter": "node" },
        "timeout": 5,
    })
}

fn page() -> Json {
    json!({
        "id": "page-on-ask",
        "event": "input.opened",
        "match": { "kind": "permission" },
        "command": { "program": "${ORRERY_HOOKS_DIR}/page.sh" },
        "env": { "PAGER_TOKEN": { "secret": "pager-token" } },
    })
}

/// A configuration of `list` that does not opt in.
fn without_opt_in(list: Json, extra: Json) -> Json {
    let hooks = json!({
        "sources": ["daemon", "workflow", "node"],
        "limits": { "maxConcurrent": 16, "queuePerHook": 1000, "retainDays": 30 },
        "http": { "allowedUrls": ["https://hooks.example.com/*"] },
        "list": list,
    });
    json!({
        "version": CONFIG_HOOKS_VERSION,
        "secrets": {
            "hook-signing": { "host": "local", "provider": "env", "name": "HOOK_SIGNING" },
            "pager-token": { "host": "local", "provider": "env", "name": "PAGER_TOKEN" },
        },
        "hooks": with(&hooks, extra),
    })
}

fn opted_in(config: &Json) -> Json {
    with(config, json!({ "experimental": { "hooks": true } }))
}

fn hooks_config(list: Json, extra: Json) -> Json {
    opted_in(&without_opt_in(list, extra))
}

fn config_issues(raw: &Json) -> Vec<(String, String)> {
    issues(&ORRERY_CONFIG_SCHEMA, raw)
}

fn hook_ids(config: &OrreryConfig) -> Vec<&str> {
    let list = config.hooks.as_ref().unwrap().list.as_ref().unwrap();
    list.iter().map(|hook| hook.id.as_str()).collect()
}

fn flag_off(path: &str) -> (String, String) {
    (path.to_owned(), HOOKS_FLAG_OFF_MESSAGE.to_owned())
}

fn build_context() -> Json {
    json!({ "id": "build-context", "event": "prompt.pre", "command": { "program": "/opt/hooks/build-context.sh" } })
}

fn review_needs_tests() -> Json {
    json!({
        "id": "review-needs-tests",
        "event": "step.completing",
        "match": { "node": "review", "artifactKind": "review" },
        "command": { "program": "${ORRERY_HOOKS_DIR}/review-has-tests.py", "interpreter": "python3" },
        "onFailure": "continue",
    })
}

/// A workflow without hooks.
fn workflow() -> Json {
    json!({
        "id": "ai-sdlc",
        "name": "AI SDLC",
        "version": "3",
        "start": "start",
        "nodes": {
            "start": { "type": "start" },
            "review": { "type": "agent", "agent": { "role": "reviewer" }, "prompt": "review" },
            "done": { "type": "end" },
        },
        "edges": [{ "from": "start", "to": "review" }, { "from": "review", "to": "done" }],
    })
}

/// The design's example: a workflow with hooks of its own and on a node, and the marker.
fn with_hooks() -> Json {
    edited(&workflow(), |workflow| {
        workflow["capabilities"] = json!({ "hooks": true });
        workflow["hooks"] = json!([review_needs_tests()]);
        workflow["nodes"]["review"]["hooks"] = json!([build_context()]);
    })
}

fn workflow_issues(raw: &Json) -> Vec<(String, String)> {
    issues(&WORKFLOW_DEFINITION_SCHEMA, raw)
}

fn document(file: &str) -> Json {
    let text = fs::read_to_string(repository(file)).unwrap();
    parse_workflow_document(&text, file).unwrap()
}

mod with_the_flag_off_nothing_changes {
    use super::*;

    #[test]
    fn an_example_configuration_is_read_the_same_with_the_flag_off_and_on() {
        for file in ["examples/orrery.config.yaml", "examples/jev/orrery.config.yaml"] {
            let mut raw = document(file);
            if raw.get("experimental").is_none() {
                raw["experimental"] = json!({});
            }
            let off = to_value(&parse_orrery_config(&raw).unwrap());
            raw["experimental"]["hooks"] = json!(true);
            let mut on = to_value(&parse_orrery_config(&raw).unwrap());
            on["experimental"].as_object_mut().unwrap().shift_remove("hooks");
            assert_eq!(on, off, "{file}");
            assert!(off.get("hooks").is_none(), "{file}");
        }
    }

    #[test]
    fn a_shipped_workflow_is_read_the_same_with_the_flag_off_and_on() {
        let files = fs::read_dir(repository("workflows")).unwrap();
        let names: Vec<String> = files
            .map(|file| file.unwrap().file_name().into_string().unwrap())
            .collect();
        assert!(!names.is_empty());
        for name in names {
            let raw = document(&format!("workflows/{name}"));
            let read = |flags: &[&str]| {
                let _flags = only_features(flags);
                WORKFLOW_DEFINITION_SCHEMA.parse(&raw).unwrap()
            };
            let off = read(&[]);
            assert_eq!(read(&["hooks"]), off, "{name}");
            assert!(off.get("hooks").is_none(), "{name}");
        }
    }
}

mod a_configuration_with_hooks_declares_version_3 {
    use super::*;

    #[test]
    fn the_designs_example_is_accepted_with_the_flag_on() {
        let config = parse_orrery_config(&hooks_config(json!([notify(), deny_psql(), page()]), json!({}))).unwrap();
        assert_eq!(config.version, 3);
        assert_eq!(hook_ids(&config), ["notify-failures", "no-prod-psql", "page-on-ask"]);
        // Definitions stay as written: no defaults are filled in.
        let list = config.hooks.unwrap().list.unwrap();
        assert_eq!(to_value(&list[2]), page());
    }

    #[test]
    fn hooks_under_an_earlier_version_are_refused_naming_the_version() {
        for version in [1, 2] {
            let raw = with(
                &hooks_config(json!([notify()]), json!({})),
                json!({ "version": version }),
            );
            let issues = config_issues(&raw);
            assert_eq!(paths(&issues), ["version"], "{version}");
            assert!(issues[0].1.contains("version: 3"), "{}", issues[0].1);
        }
    }

    #[test]
    fn a_release_that_knows_only_versions_1_and_2_refuses_it() {
        // The version field as releases without hooks read it: the first two of its options.
        fn options(schema: &Schema) -> &[Schema] {
            match &schema.node().kind {
                Kind::Union(options) => options,
                Kind::Default { of, .. } | Kind::Optional(of) => options(of),
                other => panic!("{other:?}"),
            }
        }
        let versions = options(ORRERY_CONFIG_SCHEMA.field("version").unwrap());
        assert_eq!(versions.len(), 3);
        assert!(versions[0].accepts(&json!(1)) && versions[1].accepts(&json!(2)));
        let hooks = json!(CONFIG_HOOKS_VERSION);
        assert!(!versions[..2].iter().any(|version| version.accepts(&hooks)));
    }

    #[test]
    fn it_is_refused_with_the_flag_off_naming_the_flag_and_so_is_version_3_alone() {
        assert_eq!(
            config_issues(&without_opt_in(json!([notify()]), json!({}))),
            [flag_off("hooks")]
        );
        assert_eq!(config_issues(&json!({ "version": 3 })), [flag_off("version")]);
        assert_eq!(config_issues(&json!({ "hooks": {} })), [flag_off("hooks")]);
        assert!(HOOKS_FLAG_OFF_MESSAGE.contains("ORRERY_EXPERIMENTAL=hooks"));
        assert!(HOOKS_FLAG_OFF_MESSAGE.contains("experimental: { hooks: true }"));
    }

    #[test]
    fn a_file_that_opts_in_itself_is_accepted_with_the_processs_flag_off() {
        let off = only_features(&[]);
        let raw = without_opt_in(json!([notify()]), json!({}));
        let config = parse_orrery_config(&opted_in(&raw)).unwrap();
        assert_eq!(hook_ids(&config), ["notify-failures"]);
        // Only a `true` opts in.
        let opted_out = with(&raw, json!({ "experimental": { "hooks": false } }));
        assert_eq!(config_issues(&opted_out), [flag_off("hooks")]);
        drop(off);
    }

    #[test]
    fn a_file_is_never_checked_by_the_running_processs_opt_in() {
        // A daemon that started from a file opting in: the file it would start with next must opt in itself.
        let _process = only_features(&["hooks"]);
        let raw = without_opt_in(json!([notify()]), json!({}));
        assert_eq!(config_issues(&raw), [flag_off("hooks")]);
        assert_eq!(config_issues(&json!({ "version": 3 })), [flag_off("version")]);
        assert_eq!(config_issues(&opted_in(&raw)), []);
    }

    /// Set only for the process that `the_environments_opt_in_reaches_every_file` starts.
    const STARTED: &str = "ORRERY_TEST_HOOKS_ENVIRONMENT";

    /// The process with the opt-in in its environment.
    #[test]
    fn environment_process() {
        if std::env::var_os(STARTED).is_none() {
            return;
        }
        assert_eq!(config_issues(&without_opt_in(json!([notify()]), json!({}))), []);
        assert_eq!(parse_orrery_config(&json!({ "version": 3 })).unwrap().version, 3);
    }

    #[test]
    fn the_environments_opt_in_reaches_every_file() {
        let test = format!("{}::environment_process", module_path!().split_once("::").unwrap().1);
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &test])
            .env(STARTED, "1")
            .env("ORRERY_EXPERIMENTAL", "hooks")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && said.contains("1 passed"), "{said}");
    }

    #[test]
    fn version_3_without_hooks_is_accepted_with_the_flag_on() {
        let config = parse_orrery_config(&opted_in(&json!({ "version": 3 }))).unwrap();
        assert_eq!(config.version, 3);
    }
}

mod validation_names_every_invalid_hook_by_its_path_and_no_value {
    use super::*;

    #[test]
    fn each_problem_in_the_list_is_named_by_its_path() {
        let bad = json!([
            notify(),
            with(&deny_psql(), json!({ "id": "regex", "match": { "tool": "^psql$" } })),
            with(
                &deny_psql(),
                json!({ "id": "unknown-field", "match": { "outcome": "failure" } })
            ),
            with(
                &deny_psql(),
                json!({ "id": "fixed-failure", "onFailure": "continue" })
            ),
            with(&deny_psql(), json!({ "id": "slow", "timeout": 31 })),
            with(
                &notify(),
                json!({ "id": "two-handlers", "command": { "program": "/opt/hooks/x" } })
            ),
            { "id": "no-handler", "event": "run.finished" },
            with(
                &page(),
                json!({ "id": "literal-env", "env": { "MODE": "literal-env-value-canary" } })
            ),
            with(
                &page(),
                json!({ "id": "unknown-secret", "env": { "TOKEN": { "secret": "missing-secret" } } })
            ),
            notify(),
        ]);
        let issues = config_issues(&hooks_config(bad, json!({})));
        let paths = paths(&issues);
        for path in [
            "hooks.list[1].match.tool",
            "hooks.list[2].match",
            "hooks.list[3].onFailure",
            "hooks.list[4].timeout",
            "hooks.list[5]",
            "hooks.list[6]",
            "hooks.list[9].id",
        ] {
            assert!(paths.contains(&path), "{path}: {paths:?}");
        }
        assert!(!paths.contains(&"hooks.list[7].env.MODE"));
        let text = format!("{issues:?}");
        for value in [
            "^psql$",
            "literal-env-value-canary",
            "hooks.example.com",
            "deny-prod.mjs",
            "/opt/hooks/x",
        ] {
            assert!(!text.contains(value), "{value}: {text}");
        }
    }

    #[test]
    fn a_secret_is_defined_on_the_daemons_host_and_not_pinned() {
        let at = |http: Json| with(&json!({ "url": "https://hooks.example.com/x" }), http);
        let list = json!([
            with(
                &page(),
                json!({ "id": "missing", "env": { "A": { "secret": "missing-secret" } } })
            ),
            with(
                &page(),
                json!({ "id": "remote", "env": { "A": { "secret": "remote-secret" } } })
            ),
            with(
                &notify(),
                json!({ "id": "pinned", "http": at(json!({ "signingKey": { "secret": "pinned" } })) })
            ),
            with(
                &notify(),
                json!({
                    "id": "header",
                    "http": at(json!({ "headers": { "Authorization": { "secret": "remote-secret" } } })),
                })
            ),
            with(
                &page(),
                json!({ "id": "inherited", "env": { "A": { "secret": "constructor" } } })
            ),
        ]);
        let mut raw = hooks_config(list, json!({}));
        raw["hosts"] = json!([
            { "id": "local", "type": "local" },
            { "id": "box", "type": "ssh", "host": "box.example" },
        ]);
        raw["secrets"]["remote-secret"] = json!({ "host": "box", "provider": "env", "name": "REMOTE" });
        raw["secrets"]["pinned"] = json!({
            "host": "local",
            "provider": "env",
            "name": "PINNED",
            "destination": "https://judge.example",
        });
        let issues = config_issues(&raw);
        assert_eq!(
            paths(&issues),
            [
                "hooks.list[0].env.A",
                "hooks.list[1].env.A",
                "hooks.list[2].http.signingKey",
                "hooks.list[3].http.headers.Authorization",
                "hooks.list[4].env.A",
            ]
        );
        assert!(issues[1].1.contains("daemon's own host"), "{}", issues[1].1);
    }

    #[test]
    fn repository_sources_a_source_twice_and_a_bad_allowed_url_are_refused() {
        let extra = json!({
            "sources": ["daemon", "repo"],
            "http": { "allowedUrls": ["ftp://x/*", "https://ok/*"] },
        });
        let issues = config_issues(&hooks_config(json!([]), extra));
        assert_eq!(paths(&issues), ["hooks.sources[1]", "hooks.http.allowedUrls[0]"]);
        assert!(issues[0].1.contains("not available yet"), "{}", issues[0].1);
        let twice = hooks_config(json!([]), json!({ "sources": ["daemon", "daemon"] }));
        assert_eq!(paths(&config_issues(&twice)), ["hooks.sources"]);
    }

    #[test]
    fn an_unknown_key_in_the_hooks_section_is_refused() {
        let raw = hooks_config(json!([]), json!({ "async": true }));
        assert_eq!(paths(&config_issues(&raw)), ["hooks"]);
    }
}

mod workflow_and_node_hooks {
    use super::*;

    #[test]
    fn the_designs_workflow_is_accepted_with_the_marker() {
        let _on = only_features(&["hooks"]);
        let definition = WORKFLOW_DEFINITION_SCHEMA.parse(&with_hooks()).unwrap();
        assert_eq!(definition["hooks"], json!([review_needs_tests()]));
        assert_eq!(definition["nodes"]["review"]["hooks"], json!([build_context()]));
        assert_eq!(definition["capabilities"], json!({ "hooks": true }));
    }

    #[test]
    fn hooks_need_the_marker_which_releases_without_hooks_refuse_as_an_unknown_key() {
        let _on = only_features(&["hooks"]);
        let unmarked = |workflow: &mut Json| {
            workflow.as_object_mut().unwrap().shift_remove("capabilities");
        };
        let issues = workflow_issues(&edited(&with_hooks(), unmarked));
        assert_eq!(paths(&issues), ["capabilities.hooks"]);
        assert!(issues[0].1.contains("capabilities: { hooks: true }"), "{}", issues[0].1);
        let node_only = edited(&workflow(), |workflow| {
            workflow["nodes"]["review"]["hooks"] = json!([build_context()]);
        });
        assert_eq!(paths(&workflow_issues(&node_only)), ["capabilities.hooks"]);
        // `capabilities` as releases without hooks read it (strict since 0.8.0) refuses the marker.
        assert!(!CAPABILITY_SCOPE_SCHEMA.accepts(&json!({ "hooks": true })));
    }

    #[test]
    fn hooks_and_the_marker_are_refused_with_the_flag_off_wherever_they_are() {
        let _off = only_features(&[]);
        assert_eq!(
            workflow_issues(&with_hooks()),
            [
                flag_off("capabilities.hooks"),
                flag_off("hooks"),
                flag_off("nodes.review.hooks")
            ]
        );
    }

    #[test]
    fn an_event_a_scope_never_sees_and_a_matcher_field_it_fixes_are_refused() {
        let _on = only_features(&["hooks"]);
        let raw = edited(&with_hooks(), |workflow| {
            let command = review_needs_tests()["command"].take();
            workflow["hooks"] = json!([
                { "id": "plan", "event": "plan.changed", "command": command },
                with(&review_needs_tests(), json!({ "id": "wf", "match": { "workflow": "ai-sdlc" } })),
            ]);
            workflow["nodes"]["review"]["hooks"] = json!([
                with(&build_context(), json!({ "id": "admit", "event": "run.admit" })),
                with(&build_context(), json!({ "id": "node", "match": { "node": "review" } })),
                build_context(),
                build_context(),
            ]);
        });
        assert_eq!(
            paths(&workflow_issues(&raw)),
            [
                "hooks[0].event",
                "hooks[1].match.workflow",
                "nodes.review.hooks[0].event",
                "nodes.review.hooks[1].match.node",
                "nodes.review.hooks[3].id",
            ]
        );
    }

    #[test]
    fn hooks_on_a_node_inside_an_inline_graph_are_refused() {
        let _on = only_features(&["hooks"]);
        let raw = edited(&with_hooks(), |workflow| {
            workflow["nodes"] = json!({
                "start": { "type": "start" },
                "review": { "type": "agent", "agent": { "role": "reviewer" }, "prompt": "review" },
                "done": { "type": "end" },
                "loop": {
                    "type": "loop",
                    "mode": "while",
                    "condition": "false",
                    "body": {
                        "graph": {
                            "start": "s",
                            "nodes": { "s": { "type": "start" }, "inner": { "type": "end", "hooks": [build_context()] } },
                            "edges": [{ "from": "s", "to": "inner" }],
                        },
                    },
                },
            });
        });
        assert_eq!(
            paths(&workflow_issues(&raw)),
            ["nodes.loop.body.graph.nodes.inner.hooks"]
        );
    }
}
