//! The version rules, the lists of methods, and the params and results of the methods that have no test
//! file of their own.
//!
//! The envelope, `protocolError` and the schemas of `hello` are in the recorded answers of
//! `protocol/wire.parse-message`, `wire.protocol-error`, `wire.hello-params` and `wire.hello-result`.

use orrery_protocol::version::ProtocolVersion;
use orrery_protocol::{
    ARTIFACT_TEXT_LIMIT_BYTES, ARTIFACTS_GET_PARAMS_SCHEMA, CONFIG_APPLY_METHOD, CONFIG_CHANGED,
    CONFIG_CHANGED_PARAMS_SCHEMA, CONFIG_DOCUMENT_VIEW_SCHEMA, CONFIG_GET_METHOD, CONFIG_GET_RESULT_SCHEMA,
    CONFIG_SET_METHOD, CONFIG_SET_PARAMS_SCHEMA, CONTROL_ERROR_CODES, CONTROL_METHODS, ConfigGetResult,
    ConfigSetParams, DAEMON_CAPABILITIES, DaemonCapability, NOTIFICATION_METHODS, PROTOCOL_VERSION,
    ProtocolOnlyErrorCode, READ_METHODS, RUNS_EVENTS_PARAMS_SCHEMA, format_protocol_version, is_compatible,
    is_text_media_type, protocol_error,
};
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn v(major: i64, minor: i64) -> ProtocolVersion {
    ProtocolVersion { major, minor }
}

/// `value` with the fields of `more`.
fn with(value: &Value, more: Value) -> Value {
    let mut value = value.clone();
    let (Value::Object(fields), Value::Object(more)) = (&mut value, more) else {
        panic!("two objects");
    };
    fields.extend(more);
    value
}

// ---------------------------------------------------------------- protocol version

#[test]
fn a_version_formats_as_major_minor() {
    assert_eq!(format_protocol_version(&v(1, 4)), "1.4");
}

#[test]
fn compatible_on_the_same_major_when_the_daemon_is_at_least_the_clients_minor() {
    assert!(is_compatible(&v(1, 0), &v(1, 2)));
    assert!(!is_compatible(&v(1, 2), &v(1, 0)));
    assert!(!is_compatible(&v(1, 0), &v(2, 0)));
    assert!(is_compatible(&PROTOCOL_VERSION, &PROTOCOL_VERSION));
}

// ---------------------------------------------------------------- hello

#[test]
fn lists_the_artifact_reads_among_the_read_methods() {
    assert!(READ_METHODS.contains(&"artifacts.list"));
    assert!(READ_METHODS.contains(&"artifacts.get"));
}

#[test]
fn puts_config_get_with_the_reads_and_config_set_with_the_writes_and_mints_no_capability() {
    // Reading what a daemon is configured with is not a different class of thing from reading what it
    // has run; writing it is a write, and `--read-only` omits it (#174).
    assert!(READ_METHODS.contains(&CONFIG_GET_METHOD));
    assert!(CONTROL_METHODS.contains(&CONFIG_SET_METHOD));
    let capabilities = [
        "operator.discover",
        "operator.page",
        "operator.config",
        "operator.preflight",
        "operator.artifact",
        "operator.hostResources",
        "operator.submitRequest",
        "operator.admitRun",
        "operator.admission",
        "operator.reconcileAdmission",
        "operator.cancel",
        "operator.answer",
        "operator.commandStatus",
        "operator.continueRun",
        "operator.continuation",
        "operator.reconcileContinuation",
        "operator.revise",
        "inputs.live",
        "inputs.revise",
        "inputs.revisionPending",
        "inputs.replaceRevision",
        "runs.read",
        "runs.subscribe",
        "runs.admit",
        "admissions.get",
        "admissions.reconcile",
        "runs.continue",
        "continuations.get",
        "continuations.reconcile",
        "runs.control",
        "plan.read",
        "plan.write",
        "workflows.validateInputs",
    ];
    assert_eq!(DAEMON_CAPABILITIES, capabilities);
    let named: Vec<_> = DaemonCapability::ALL.iter().map(|name| name.as_str()).collect();
    assert_eq!(named, capabilities);
}

// ---------------------------------------------------------------- the configuration methods (#174, #266)

fn view() -> Value {
    json!({
        "document": "config",
        "path": "/w/orrery.config.yaml",
        "exists": true,
        "revision": "abc",
        "text": "version: 1\n",
        "parsed": { "version": 1 },
    })
}

#[test]
fn config_set_takes_exactly_one_of_text_and_patch() {
    let base = json!({ "document": "config", "expectedRevision": "abc" });
    let accepts = |more| CONFIG_SET_PARAMS_SCHEMA.accepts(&with(&base, more));
    assert!(accepts(json!({ "text": "version: 1\n" })));
    assert!(accepts(json!({ "patch": [{ "path": "storeDir", "value": ".x" }] })));
    // Both is ambiguous and neither is a no-op asking to be mistaken for a write.
    assert!(!accepts(json!({ "text": "", "patch": [] })));
    assert!(!accepts(json!({})));
}

#[test]
fn a_patch_entry_may_omit_its_value_which_means_delete_the_key() {
    let sent = json!({ "document": "config", "expectedRevision": "abc", "patch": [{ "path": "storeDir" }] });
    let parsed: ConfigSetParams = CONFIG_SET_PARAMS_SCHEMA.read(&sent).unwrap();
    let patch = parsed.patch.unwrap();
    assert_eq!(patch[0].path, "storeDir");
    assert_eq!(patch[0].value, None);
    // Not the same as a value of `null`, which is written.
    let sent = with(&sent, json!({ "patch": [{ "path": "storeDir", "value": null }] }));
    let parsed: ConfigSetParams = CONFIG_SET_PARAMS_SCHEMA.read(&sent).unwrap();
    assert_eq!(parsed.patch.unwrap()[0].value, Some(Value::Null));
}

#[test]
fn carries_each_documents_own_path_and_revision_and_an_empty_revision_when_absent() {
    assert!(CONFIG_DOCUMENT_VIEW_SCHEMA.accepts(&view()));
    assert!(CONFIG_DOCUMENT_VIEW_SCHEMA.accepts(&json!({
        "document": "permissions",
        "path": "/w/orrery.permissions.json",
        "exists": false,
        "revision": "",
        "text": "",
    })));
    assert!(!CONFIG_DOCUMENT_VIEW_SCHEMA.accepts(&with(&view(), json!({ "document": "workflows" }))));
}

#[test]
fn labels_every_effective_rule_with_the_document_it_came_from() {
    let permissions = json!({ "document": "permissions", "path": "/w/orrery.permissions.json" });
    let result: ConfigGetResult = CONFIG_GET_RESULT_SCHEMA
        .read(&json!({
            "config": view(),
            "permissions": with(&view(), permissions),
            "schema": [{ "path": "storeDir", "type": "string", "required": false, "default": ".orrery" }],
            "effective": {
                "agents": {
                    "claude": {
                        "default": "ask",
                        "rules": [
                            { "match": { "kind": "execute" }, "decision": "allow", "source": "config" },
                            {
                                "match": { "kind": "edit" },
                                "decision": "allow",
                                "source": "permissions",
                                "addedAt": "2026-09-20T10:00:00Z",
                            },
                        ],
                    },
                },
            },
            "asOf": "2026-09-21T12:00:00Z",
        }))
        .unwrap();
    let rules = &result.effective.agents["claude"].rules;
    let sources: Vec<_> = rules.iter().map(|rule| rule.source.as_str()).collect();
    assert_eq!(sources, ["config", "permissions"]);
}

#[test]
fn config_changed_is_a_notification_with_no_run_id_and_no_seq_like_agent_changed() {
    assert!(NOTIFICATION_METHODS.contains(&CONFIG_CHANGED));
    let schema = &CONFIG_CHANGED_PARAMS_SCHEMA;
    let sent = json!({
        "subscriptionId": "sub-1",
        "document": "permissions",
        "revision": "abc",
        "path": "/w/p.json",
        "at": "now",
    });
    assert_eq!(schema.safe_parse(&sent).unwrap(), sent);
    assert!(!schema.has_field("seq"));
    assert!(!schema.has_field("runId"));
}

#[test]
fn has_a_stale_revision_code_a_form_can_branch_on() {
    assert!(CONTROL_ERROR_CODES.contains(&"CONFIG_STALE"));
    let Value::Object(details) = json!({ "document": "config" }) else {
        panic!("an object");
    };
    let error = protocol_error(ProtocolOnlyErrorCode::ConfigStale, "moved", Some(details));
    assert_eq!(error.code, "CONFIG_STALE");
    let details: Vec<_> = error.details.unwrap().into_iter().collect();
    assert_eq!(details, [("document".to_owned(), json!("config"))]);
}

// ---------------------------------------------------------------- runs.events params

#[test]
fn runs_events_takes_a_step_run_beside_the_type_filter_and_still_refuses_two_anchors() {
    let schema = &RUNS_EVENTS_PARAMS_SCHEMA;
    let sent = json!({ "runId": "r", "stepRunId": "s-1", "types": ["agent.update"] });
    assert_includes(
        &schema.safe_parse(&sent).unwrap(),
        json!({ "stepRunId": "s-1", "types": ["agent.update"], "limit": 200 }),
    );
    assert!(!schema.accepts(&json!({ "runId": "r", "stepRunId": "", "limit": 10 })));
    assert!(!schema.accepts(&json!({ "runId": "r", "stepRunId": "s-1", "after": 1, "before": 5 })));
}

// ---------------------------------------------------------------- artifacts

#[test]
fn knows_which_media_types_are_text_a_client_can_render() {
    for media_type in [
        "text/markdown",
        "text/plain; charset=utf-8",
        "application/json",
        "application/vnd.orrery+yaml",
    ] {
        assert!(is_text_media_type(media_type), "{media_type}");
    }
    for media_type in ["image/png", "application/pdf", "application/octet-stream"] {
        assert!(!is_text_media_type(media_type), "{media_type}");
    }
}

#[test]
fn an_artifact_is_addressed_by_id_or_by_run_and_name_and_never_by_both_or_neither() {
    let schema = &ARTIFACTS_GET_PARAMS_SCHEMA;
    assert_includes(
        &schema.safe_parse(&json!({ "artifactId": "a" })).unwrap(),
        json!({ "artifactId": "a", "maxBytes": ARTIFACT_TEXT_LIMIT_BYTES }),
    );
    assert!(schema.accepts(&json!({ "runId": "r", "name": "spec", "version": 3 })));
    assert!(!schema.accepts(&json!({})));
    assert!(!schema.accepts(&json!({ "runId": "r" })));
    assert!(!schema.accepts(&json!({ "artifactId": "a", "runId": "r", "name": "spec" })));
}

// ---------------------------------------------------------------- the authenticated control service

#[test]
fn classifies_generation_activation_and_admission_recovery_with_the_authenticated_control_service() {
    for method in [
        CONFIG_APPLY_METHOD,
        "requests.submit",
        "requests.reconcile",
        "requests.admission",
        "requests.admissions",
    ] {
        assert!(CONTROL_METHODS.contains(&method), "{method}");
        assert!(!READ_METHODS.contains(&method), "{method}");
    }
}
