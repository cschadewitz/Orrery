//! From packages/protocol/test/agent-ui-views.test.ts and agent-ui-feedback.test.ts: the wire shapes of
//! a person's own views (#1967, protocol 2.141), of the comments on them (#1972, 2.143) and of
//! `ui.changed`. What the daemon does with them is tested where it lives.

use std::collections::BTreeSet;
use std::path::PathBuf;

use orrery_protocol::agent_ui::*;
use orrery_protocol::agent_ui_example::UI_EXAMPLE_SPEC;
use orrery_protocol::generated::subscriptions::{NOTIFICATION_METHODS, NOTIFICATION_PARAMS, UI_CHANGED};
use orrery_protocol::operator_reads::{DISCOVERY_ADDED_AFTER_2_36, legacy_operations};
use orrery_protocol::version::{ProtocolVersion, is_compatible};
use orrery_protocol::{NewerMinor, PROTOCOL_VERSION, UI_LIMITS, ui_nodes, validate_ui_spec};
use orrery_schema::Schema;
use serde_json::{Value, json};

const VIEW: &str = "view_01JZ0000000000000000000000";
const FEEDBACK: &str = "vev_01JZ0000000000000000000001";
const OTHER: &str = "vev_01JZ0000000000000000000002";
const AT: &str = "2026-12-10T00:00:00.000Z";

/// `value` with these keys on top.
fn with(value: &Value, more: &Value) -> Value {
    let mut value = value.clone();
    for (key, more) in more.as_object().expect("an object") {
        value[key] = more.clone();
    }
    value
}

fn without(value: &Value, key: &str) -> Value {
    let mut value = value.clone();
    value.as_object_mut().expect("an object").shift_remove(key);
    value
}

#[track_caller]
fn accepts(schema: &Schema, values: impl IntoIterator<Item = Value>) {
    for value in values {
        assert!(schema.accepts(&value), "{value}");
    }
}

#[track_caller]
fn refuses(schema: &Schema, values: impl IntoIterator<Item = Value>) {
    for value in values {
        assert!(!schema.accepts(&value), "{value}");
    }
}

/// `value` is what the schema reads of it: it drops nothing and adds nothing.
#[track_caller]
fn keeps(schema: &Schema, value: &Value) {
    assert_eq!(schema.safe_parse(value).as_ref(), Ok(value));
}

fn example_spec() -> Value {
    orrery_js::json::parse(UI_EXAMPLE_SPEC).expect("JSON")
}

fn sorted(mut names: Vec<&str>) -> Vec<&str> {
    names.sort_unstable();
    names
}

fn fixture(file: &str) -> Value {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../packages/protocol/fixtures/agent-ui-v1");
    let text = std::fs::read_to_string(root.join(file)).expect("a fixture");
    orrery_js::json::parse(&text).expect("JSON")
}

mod the_view_methods {
    use super::*;

    #[test]
    fn are_reads_one_proposal_and_decisions_each_under_exactly_one_grant() {
        let brought = ProtocolVersion { major: 2, minor: 143 };
        assert!(is_compatible(&brought, &PROTOCOL_VERSION));
        assert_eq!(UI_VIEW_READ_METHODS, ["ui.views.list", "ui.views.get"]);
        assert_eq!(UI_DATA_METHODS, ["ui.data.query"]);
        assert_eq!(UI_FEEDBACK_READ_METHODS, ["ui.feedback.list"]);
        assert_eq!(UI_FEEDBACK_WRITE_METHODS, ["ui.feedback.add", "ui.feedback.resolve"]);
        let reads = [
            UI_CATALOG_METHODS,
            UI_VIEW_READ_METHODS,
            UI_DATA_METHODS,
            UI_FEEDBACK_READ_METHODS,
        ];
        assert_eq!(UI_READ_METHODS, reads.concat());
        assert_eq!(
            UI_WRITE_METHODS,
            [
                "ui.views.save",
                "ui.views.activate",
                "ui.views.pin",
                "ui.views.unpin",
                "ui.views.rename",
                "ui.views.delete",
                "ui.feedback.add",
                "ui.feedback.resolve",
            ]
        );
        assert_eq!(UI_METHODS, [UI_READ_METHODS, UI_WRITE_METHODS].concat());
        assert_eq!(UI_METHODS.iter().collect::<BTreeSet<_>>().len(), 14);
        // Each method needs exactly one grant, and proposing is not keeping (ADR 0016, "Authority").
        assert_eq!(UI_PROPOSE_METHODS, ["ui.views.save"]);
        let decisions = UI_WRITE_METHODS.iter().filter(|method| **method != "ui.views.save");
        assert!(UI_MANAGE_METHODS.iter().eq(decisions));
        // A person's own words are a decision too (2.143): a proposer reads comments and writes none.
        for method in UI_FEEDBACK_WRITE_METHODS {
            assert!(UI_MANAGE_METHODS.contains(method));
        }
        assert!(ui_granted_methods("ui.read").any(|method| method == "ui.feedback.list"));
        assert_eq!(UI_GRANTS, ["ui.read", "ui.propose", "ui.manage", "ui.data.read"]);
        assert!(UI_METHOD_GRANTS.iter().map(|(grant, _)| grant).eq(UI_GRANTS));
        let granted: Vec<&str> = UI_GRANTS.iter().flat_map(|grant| ui_granted_methods(grant)).collect();
        assert_eq!(sorted(granted), sorted(UI_METHODS.to_vec()));
        assert_eq!(UI_PROPOSER_GRANTS, ["ui.read", "ui.propose"]);
        for method in UI_PROPOSER_GRANTS.iter().flat_map(|grant| ui_granted_methods(grant)) {
            assert!(!UI_MANAGE_METHODS.contains(&method), "{method}");
        }
        // None is in the list a client from before 2.37 is given.
        assert!(legacy_operations(UI_METHODS).is_empty());
        for method in UI_METHODS {
            assert!(DISCOVERY_ADDED_AFTER_2_36.contains(method), "{method}");
        }
    }

    #[test]
    fn name_a_view_by_its_id_in_one_spelling_and_never_an_owner() {
        for schema in [
            &UI_VIEWS_GET_PARAMS_SCHEMA,
            &UI_VIEWS_PIN_PARAMS_SCHEMA,
            &UI_VIEWS_DELETE_PARAMS_SCHEMA,
        ] {
            accepts(schema, [json!({ "viewId": VIEW })]);
            let lower = VIEW.to_lowercase();
            for id in [&*lower, "view_1", "../x", "mem_01JZ0000000000000000000000", ""] {
                refuses(schema, [json!({ "viewId": id })]);
            }
            refuses(
                schema,
                [
                    json!({ "viewId": 7 }),
                    json!({ "viewId": VIEW, "owner": "casey" }),
                    json!({ "viewId": VIEW, "principal": "casey" }),
                    json!({ "viewId": VIEW, "principalId": "casey" }),
                    json!({}),
                ],
            );
        }
        let list = &UI_VIEWS_LIST_PARAMS_SCHEMA;
        accepts(list, [json!({}), json!({ "status": "draft", "pinned": false })]);
        refuses(list, [json!({ "status": "deleted" }), json!({ "owner": "casey" })]);
        accepts(&UI_VIEWS_GET_PARAMS_SCHEMA, [json!({ "viewId": VIEW, "revision": 3 })]);
        for revision in [json!(0), json!(-1), json!(1.5), json!("1")] {
            let params = json!({ "viewId": VIEW, "revision": revision });
            refuses(&UI_VIEWS_ACTIVATE_PARAMS_SCHEMA, [params]);
        }
        refuses(&UI_VIEWS_ACTIVATE_PARAMS_SCHEMA, [json!({ "viewId": VIEW })]);
    }

    #[test]
    fn take_a_save_as_a_new_view_or_as_a_revision_over_the_one_the_writer_read() {
        let (schema, spec) = (&UI_VIEWS_SAVE_PARAMS_SCHEMA, example_spec());
        accepts(
            schema,
            [
                json!({ "spec": spec }),
                json!({ "spec": spec, "note": "First cut." }),
                json!({ "viewId": VIEW, "expectedRevision": 2, "spec": spec }),
                // The spec is whatever JSON arrives: the validator decides, not the params schema.
                json!({ "spec": { "anything": true } }),
            ],
        );
        // One without the other is neither.
        refuses(
            schema,
            [
                json!({ "viewId": VIEW, "spec": spec }),
                json!({ "expectedRevision": 2, "spec": spec }),
            ],
        );
        // No author, owner, activation, surface, route or authority rides along: who saved it is the
        // daemon's to read from the call it verified.
        let extras = [
            json!({ "author": { "kind": "person" } }),
            json!({ "owner": "casey" }),
            json!({ "activate": true }),
            json!({ "title": "x" }),
            json!({ "surface": "tool" }),
            json!({ "surface": "person" }),
            json!({ "authority": "owner" }),
            json!({ "credentialId": "cred" }),
            json!({ "via": { "threadId": "t" } }),
        ];
        refuses(schema, extras.map(|extra| with(&json!({ "spec": spec }), &extra)));
    }

    #[test]
    fn hold_a_title_and_a_note_to_the_specs_text_rules() {
        let title = &UI_VIEW_TITLE_PARAM_SCHEMA;
        accepts(title, [json!("What is running"), json!("x".repeat(80))]);
        let long = "x".repeat(81);
        // Zero-width, a bidi override, and text that is not NFC.
        for text in [
            "",
            &long,
            " padded",
            "two\nlines",
            "a\u{200b}b",
            "\u{202e}gnp.exe",
            "e\u{301}",
        ] {
            refuses(title, [json!(text)]);
        }
        let rename = &UI_VIEWS_RENAME_PARAMS_SCHEMA;
        accepts(rename, [json!({ "viewId": VIEW, "title": "Notes" })]);
        refuses(rename, [json!({ "viewId": VIEW })]);
        let (note, most) = (&UI_VIEW_NOTE_PARAM_SCHEMA, UI_VIEW_QUOTAS.note_chars as usize);
        accepts(
            note,
            [json!("Adds a column.\nDrops the chart."), json!("x".repeat(most))],
        );
        for text in ["", &"x".repeat(most + 1), "a\u{2066}b", "tab\there"] {
            refuses(note, [json!(text)]);
        }
    }

    #[test]
    fn answer_a_view_without_its_spec_in_a_list_and_one_revisions_spec_in_a_get() {
        let view = json!({
            "id": VIEW,
            "title": "Active work",
            "status": "draft",
            "pinned": false,
            "currentRevision": 1,
            "latestRevision": 2,
            "latest": { "author": { "kind": "agent", "principal": "casey" }, "at": AT },
            "seq": 1,
            "createdAt": AT,
            "updatedAt": AT,
            "expiresAt": "2026-12-24T00:00:00.000Z",
        });
        keeps(&UI_VIEW_SUMMARY_SCHEMA, &view);
        assert!(!UI_VIEW_SUMMARY_SCHEMA.has_field("spec"));
        assert!(!UI_VIEW_SUMMARY_SCHEMA.has_field("owner"));
        let revision = json!({
            "number": 1,
            "digest": format!("sha256:{}", "0".repeat(64)),
            "author": { "kind": "person", "principal": "casey" },
            "at": AT,
        });
        let whole = with(&revision, &json!({ "spec": example_spec() }));
        let result = json!({ "view": view, "revision": whole, "history": [revision], "asOf": AT });
        accepts(&UI_VIEWS_GET_RESULT_SCHEMA, [result.clone()]);
        let odd = with(&whole, &json!({ "digest": "md5:0" }));
        refuses(
            &UI_VIEWS_GET_RESULT_SCHEMA,
            [
                with(&result, &json!({ "revision": revision })),
                with(&result, &json!({ "revision": odd })),
            ],
        );
    }

    #[test]
    fn bound_what_a_person_keeps_and_name_every_refusal() {
        let quotas = UiViewQuotas {
            views: 100,
            drafts: 20,
            revisions: 50,
            draft_days: 14,
            note_chars: 500,
            feedback_chars: 1000,
            feedback: 200,
            addresses: 50,
        };
        assert_eq!(UI_VIEW_QUOTAS, quotas);
        assert_eq!(
            UI_VIEW_REFUSALS,
            [
                "missing",
                "spec",
                "revision-stale",
                "revision-missing",
                "quota",
                "unchanged",
                "feedback-missing",
            ]
        );
    }

    /// `ui.changed` names a view and its journal's sequence, and nothing of its content.
    #[test]
    fn are_followed_by_a_notification_without_content() {
        assert_eq!(UI_CHANGED, "ui.changed");
        assert!(NOTIFICATION_METHODS.contains(&UI_CHANGED));
        let schema = &NOTIFICATION_PARAMS.get(UI_CHANGED).expect("its params");
        let params = json!({ "subscriptionId": "sub-1", "viewId": VIEW, "seq": 4, "at": AT });
        keeps(schema, &params);
        for field in ["at", "seq", "subscriptionId", "viewId"] {
            refuses(schema, [without(&params, field)]);
        }
        // Anything more a daemon sent is dropped by the parse, never passed on.
        let more = with(&params, &json!({ "title": "Secret plan" }));
        assert_eq!(schema.safe_parse(&more), Ok(params.clone()));
        refuses(
            schema,
            [
                with(&params, &json!({ "seq": -1 })),
                json!({ "subscriptionId": "sub-1" }),
            ],
        );
    }
}

mod the_feedback_methods {
    use super::*;

    #[test]
    fn are_one_read_under_ui_read_and_two_writes_under_ui_manage_all_discovered_by_name() {
        assert_eq!(
            [
                UI_FEEDBACK_LIST_METHOD,
                UI_FEEDBACK_ADD_METHOD,
                UI_FEEDBACK_RESOLVE_METHOD,
            ],
            ["ui.feedback.list", "ui.feedback.add", "ui.feedback.resolve"]
        );
        for method in UI_FEEDBACK_READ_METHODS {
            assert!(UI_READ_METHODS.contains(method));
        }
        // A proposer (`ui.read`, `ui.propose`) reads the comments and writes none.
        assert!(ui_granted_methods("ui.read").any(|method| method == UI_FEEDBACK_LIST_METHOD));
        for method in UI_FEEDBACK_WRITE_METHODS {
            assert!(UI_WRITE_METHODS.contains(method));
            assert!(UI_MANAGE_METHODS.contains(method));
            assert!(ui_granted_methods("ui.manage").any(|granted| granted == *method));
            for grant in UI_PROPOSER_GRANTS {
                assert!(!ui_granted_methods(grant).any(|granted| granted == *method));
            }
        }
        let methods = [UI_FEEDBACK_READ_METHODS, UI_FEEDBACK_WRITE_METHODS].concat();
        assert!(methods.iter().all(|method| DISCOVERY_ADDED_AFTER_2_36.contains(method)));
        assert!(legacy_operations(&methods).is_empty());
    }

    #[test]
    fn name_every_refusal_and_only_node_missing_is_not_a_view_methods_own() {
        assert_eq!(
            UI_FEEDBACK_REFUSALS,
            [
                "missing",
                "revision-missing",
                "node-missing",
                "feedback-missing",
                "quota",
                "unchanged",
            ]
        );
        let own = UI_FEEDBACK_REFUSALS
            .iter()
            .filter(|reason| !UI_VIEW_REFUSALS.contains(reason));
        assert!(own.eq(&["node-missing"]));
    }

    #[test]
    fn anchor_a_comment_to_a_view_a_revision_and_optionally_one_node_and_never_an_author() {
        let schema = &UI_FEEDBACK_ADD_PARAMS_SCHEMA;
        let base = json!({ "viewId": VIEW, "revision": 2, "text": "The table hides the failed runs." });
        accepts(
            schema,
            [base.clone(), with(&base, &json!({ "nodeId": "active-table" }))],
        );
        let long = "x".repeat(65);
        for id in ["", "1table", "a b", "a.b", &long] {
            refuses(schema, [with(&base, &json!({ "nodeId": id }))]);
        }
        refuses(
            schema,
            [json!(7), json!(null)].map(|id| with(&base, &json!({ "nodeId": id }))),
        );
        let revisions = [json!(0), json!(-1), json!(1.5), json!("2")];
        refuses(
            schema,
            revisions.map(|revision| with(&base, &json!({ "revision": revision }))),
        );
        refuses(schema, [without(&base, "revision"), without(&base, "text")]);
        let lower = VIEW.to_lowercase();
        for id in [&*lower, "view_1", "../x", FEEDBACK] {
            refuses(schema, [with(&base, &json!({ "viewId": id }))]);
        }
        // Who wrote it, and whether it is resolved or addressed, are the daemon's to record.
        let extras = [
            json!({ "author": { "kind": "person", "principal": "casey" } }),
            json!({ "owner": "casey" }),
            json!({ "principal": "casey" }),
            json!({ "surface": "tool" }),
            json!({ "resolvedAt": AT }),
            json!({ "addressedIn": 3 }),
            json!({ "id": FEEDBACK }),
        ];
        refuses(schema, extras.map(|extra| with(&base, &extra)));
    }

    #[test]
    fn hold_a_comments_text_to_the_specs_text_rules_a_thousand_characters_and_eight_lines() {
        let schema = &UI_FEEDBACK_TEXT_PARAM_SCHEMA;
        let lines = |count: i64| vec!["line"; count as usize].join("\n");
        assert_eq!(UI_VIEW_QUOTAS.feedback_chars, 1000);
        accepts(
            schema,
            [
                json!("Too wide.\nDrop the workflow column."),
                json!("x".repeat(1000)),
                json!(lines(UI_LIMITS.note_lines)),
            ],
        );
        for text in [
            "",
            &"x".repeat(1001),
            " padded",
            "trailing\n",
            "tab\there",
            "carriage\r\nreturn",
            // Zero-width, bidi override, a tag character and a variation selector: text a person cannot see.
            "a\u{200b}b",
            "\u{202e}gnp.exe",
            "ok\u{e0041}",
            "heart\u{fe0f}",
            // Not NFC.
            "e\u{301}",
            &lines(UI_LIMITS.note_lines + 1),
        ] {
            refuses(schema, [json!(text)]);
        }
    }

    #[test]
    fn list_by_view_optionally_only_the_open_or_only_the_resolved_ones() {
        let schema = &UI_FEEDBACK_LIST_PARAMS_SCHEMA;
        let base = json!({ "viewId": VIEW });
        accepts(
            schema,
            [
                base.clone(),
                with(&base, &json!({ "open": true })),
                with(&base, &json!({ "open": false })),
            ],
        );
        refuses(schema, [json!({})]);
        let extras = [
            json!({ "open": "true" }),
            json!({ "owner": "casey" }),
            json!({ "revision": 2 }),
            json!({ "nodeId": "root" }),
        ];
        refuses(schema, extras.map(|extra| with(&base, &extra)));
    }

    #[test]
    fn resolve_by_the_id_the_daemon_minted_in_one_spelling() {
        accepts(&UI_FEEDBACK_ID_SCHEMA, [json!(FEEDBACK)]);
        let schema = &UI_FEEDBACK_RESOLVE_PARAMS_SCHEMA;
        accepts(schema, [json!({ "viewId": VIEW, "feedbackId": FEEDBACK })]);
        let lower = FEEDBACK.to_lowercase();
        for id in [&*lower, "vev_1", VIEW, "", "../x"] {
            refuses(schema, [json!({ "viewId": VIEW, "feedbackId": id })]);
        }
        refuses(
            schema,
            [
                json!({ "viewId": VIEW, "feedbackId": 3 }),
                json!({ "viewId": VIEW }),
                json!({ "feedbackId": FEEDBACK }),
                json!({ "viewId": VIEW, "feedbackId": FEEDBACK, "reopen": true }),
            ],
        );
    }

    #[test]
    fn answer_a_comment_with_its_anchor_its_author_and_where_it_stands() {
        let view = json!({
            "id": VIEW,
            "title": "Active work",
            "status": "kept",
            "pinned": false,
            "currentRevision": 2,
            "latestRevision": 3,
            "latest": { "author": { "kind": "agent", "principal": "casey" }, "at": AT },
            "seq": 5,
            "createdAt": AT,
            "updatedAt": AT,
            "openFeedback": 1,
        });
        let author = json!({ "kind": "person", "principal": "casey" });
        let open = json!({
            "id": FEEDBACK,
            "revision": 2,
            "nodeId": "active-table",
            "text": "Too wide.",
            "author": author,
            "at": AT,
            "addressedIn": 3,
        });
        let resolved = json!({
            "id": OTHER,
            "revision": 1,
            "text": "Wrong title.",
            "author": author,
            "at": AT,
            "resolvedAt": AT,
        });
        let list = json!({ "view": view, "feedback": [resolved, open], "asOf": AT });
        keeps(&UI_FEEDBACK_LIST_RESULT_SCHEMA, &list);
        let one = |feedback: Value| json!({ "feedback": feedback, "view": view, "asOf": AT });
        keeps(&UI_FEEDBACK_RESULT_SCHEMA, &one(open.clone()));
        let never = with(&open, &json!({ "addressedIn": 0 }));
        refuses(&UI_FEEDBACK_RESULT_SCHEMA, [one(without(&open, "text")), one(never)]);
        let many = with(&list, &json!({ "feedback": vec![open; 201] }));
        refuses(&UI_FEEDBACK_LIST_RESULT_SCHEMA, [many]);
    }
}

mod what_2_143_adds_to_the_view_methods {
    use super::*;

    #[test]
    fn a_new_revision_may_name_the_open_comments_it_addresses_each_once_and_a_new_view_none() {
        let (schema, spec) = (&UI_VIEWS_SAVE_PARAMS_SCHEMA, example_spec());
        let revision = json!({ "viewId": VIEW, "expectedRevision": 2, "spec": spec });
        let addressing = |ids: &[&str]| with(&revision, &json!({ "addresses": ids }));
        accepts(schema, [addressing(&[FEEDBACK]), addressing(&[FEEDBACK, OTHER])]);
        refuses(
            schema,
            [
                // Who nominates is read from the verified call: no field rides along to say.
                with(&addressing(&[FEEDBACK]), &json!({ "surface": "tool" })),
                addressing(&[]),
                addressing(&[FEEDBACK, FEEDBACK]),
                addressing(&["active-table"]),
                addressing(&[FEEDBACK; 51]),
                json!({ "spec": spec, "addresses": [FEEDBACK] }),
            ],
        );
        assert_eq!(UI_VIEW_QUOTAS.addresses, 50);
    }

    #[test]
    fn the_new_fields_are_optional_so_a_2_142_answer_still_parses() {
        let author = json!({ "kind": "person", "principal": "casey" });
        let summary = json!({
            "id": VIEW,
            "title": "Active work",
            "status": "draft",
            "pinned": false,
            "currentRevision": 1,
            "latestRevision": 1,
            "latest": { "author": author, "at": AT },
            "seq": 0,
            "createdAt": AT,
            "updatedAt": AT,
        });
        keeps(&UI_VIEW_SUMMARY_SCHEMA, &summary);
        keeps(&UI_VIEW_SUMMARY_SCHEMA, &with(&summary, &json!({ "openFeedback": 0 })));
        refuses(
            &UI_VIEW_SUMMARY_SCHEMA,
            [with(&summary, &json!({ "openFeedback": -1 }))],
        );
        let digest = format!("sha256:{}", "0".repeat(64));
        let info = json!({ "number": 2, "digest": digest, "author": author, "at": AT });
        keeps(&UI_VIEW_REVISION_INFO_SCHEMA, &info);
        keeps(
            &UI_VIEW_REVISION_INFO_SCHEMA,
            &with(&info, &json!({ "addresses": [FEEDBACK] })),
        );
    }
}

/// Each `feedback` fixture is a `ui.feedback.list` result over a spec of `valid/`.
#[test]
fn the_feedback_fixtures() {
    let manifest = fixture("manifest.json");
    for entry in manifest["feedback"].as_array().expect("a list") {
        let result = fixture(entry["file"].as_str().expect("a file"));
        // Nothing in the fixture is beyond the contract: the parse drops no key.
        keeps(&UI_FEEDBACK_LIST_RESULT_SCHEMA, &result);
        assert_eq!(result["view"]["openFeedback"], entry["open"]);
        let feedback = result["feedback"].as_array().expect("a list");
        let open = feedback.iter().filter(|item| item["resolvedAt"].is_null()).count();
        assert_eq!(json!(open), entry["open"]);
        for item in feedback {
            accepts(&UI_FEEDBACK_ID_SCHEMA, [item["id"].clone()]);
            assert_eq!(item["author"]["kind"], "person");
            accepts(&UI_FEEDBACK_TEXT_PARAM_SCHEMA, [item["text"].clone()]);
        }
        // What a renderer does with an anchor: the node of the same id, or the view when there is none.
        let spec = fixture(entry["spec"].as_str().expect("a file"));
        let checked = validate_ui_spec(&spec, NewerMinor::Refuse).expect("a valid spec");
        let nodes: BTreeSet<&str> = ui_nodes(&checked.spec.root).map(|entry| entry.node.id()).collect();
        let anchored = |item: &&Value| item["nodeId"].as_str().is_some_and(|id| nodes.contains(id));
        let fall_back = feedback
            .iter()
            .filter(|item| !item["nodeId"].is_null() && !anchored(item));
        assert_eq!(
            json!(fall_back.map(|item| &item["id"]).collect::<Vec<_>>()),
            entry["unanchored"]
        );
        assert!(feedback.iter().any(|item| anchored(&item)));
        assert!(feedback.iter().any(|item| item["nodeId"].is_null()));
    }
}
