//! From packages/daemon/test/operator-mutation-authority.test.ts: an operator method's grants are
//! checked before its input is, and its audit names nothing but who called and the ids.

mod support;

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::audit::{AuditTransport, MemoryAuditSink};
use orrery_auth::guard::{Authorizer, AuthorizerOptions, RequestMeta, bind_principal};
use orrery_auth::method::{Method, MethodContext, MethodTable, params_of};
use orrery_auth::operations::{ResourceKind, operation};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Permission, Principal, PrincipalKind, RunScope};
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_base::{Json, Result, json};
use orrery_js::json::{stringify, to_value};
use orrery_protocol::ProtocolError;
use orrery_protocol::errors::{ProtocolFault, ProtocolOnlyErrorCode, protocol_error, wire_error};
use orrery_protocol::generated::operator_mutations::OPERATOR_MUTATION_CONTRACTS;
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use support::code;
use support::people::scope;

const GRANTS: [(&str, &[Permission]); 11] = [
    (
        "operator.submitRequest",
        &[Permission::RunsStart, Permission::PlanWrite],
    ),
    ("operator.admitRun", &[Permission::RunsStart]),
    ("operator.admission", &[Permission::RunsStart]),
    ("operator.reconcileAdmission", &[Permission::RunsStart]),
    ("operator.cancel", &[Permission::RunsControl]),
    ("operator.answer", &[Permission::InputsAnswer]),
    ("operator.commandStatus", &[Permission::RunsRead]),
    ("operator.continueRun", &[Permission::RunsControl]),
    ("operator.continuation", &[Permission::RunsRead]),
    ("operator.reconcileContinuation", &[Permission::RunsControl]),
    ("operator.revise", &[Permission::InputsAnswer, Permission::RunsControl]),
];

fn principal(permissions: impl IntoIterator<Item = Permission>) -> Principal {
    Principal {
        id: "authenticated-operator".to_owned(),
        kind: PrincipalKind::Credential,
        credential_id: Some("authenticated-credential".to_owned()),
        permissions: permissions.into_iter().collect(),
        scope: scope("*", RunScope::All),
        secrets: None,
        capabilities: None,
        disclosures: None,
        feedback_secrets: None,
        expires_at: None,
        device: None,
        mobile_permissions: None,
    }
}

fn everyone() -> Principal {
    principal(Permission::ALL.iter().copied())
}

fn all_but(missing: Permission) -> Principal {
    let others = Permission::ALL.iter().filter(|permission| **permission != missing);
    principal(others.copied())
}

fn meta() -> RequestMeta {
    RequestMeta::of(AuditTransport::Http)
}

/// Knows no run.
struct NoRuns;

#[async_trait(?Send)]
impl ResourceResolver for NoRuns {
    async fn run(&self, _: &str) -> Result<Option<RunFacts>> {
        Ok(None)
    }
    async fn input_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn artifact_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn claim_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn workflow_exists(&self, _: &str) -> bool {
        false
    }
}

struct Setup {
    audit: Rc<MemoryAuditSink>,
    authorizer: Rc<Authorizer>,
}

fn setup() -> Setup {
    let audit = Rc::new(MemoryAuditSink::default());
    let mut options = AuthorizerOptions::new(Rc::new(NoRuns), OwnershipStore::in_memory());
    options.audit = Some(audit.clone());
    Setup {
        audit,
        authorizer: Authorizer::new(options),
    }
}

impl Setup {
    fn records(&self) -> Json {
        to_value(&*self.audit.records.borrow())
    }

    /// The order of the daemon's `dispatch`: the operation, then the input, then the method.
    async fn dispatch(&self, methods: &MethodTable, caller: &Principal, name: &str, params: Json) -> DispatchResult {
        let bound = bind_principal(&MethodContext::default(), caller.clone(), meta());
        let guarded = self.authorizer.guard(methods);
        self.authorizer
            .check_operation(caller, name, methods.contains_key(name), &meta())
            .map_err(|error| wire_error(&error))?;
        let method = &guarded[name];
        let params = method.params.safe_parse(&params).map_err(|_| {
            let message = format!("invalid params for '{name}'");
            protocol_error(ProtocolOnlyErrorCode::ProtocolMessage, message, None)
        })?;
        (method.handle)(params, bound).await.map_err(|error| wire_error(&error))
    }

    async fn call(&self, methods: &MethodTable, caller: Principal, name: &str, params: Json) -> Result<Json> {
        let bound = bind_principal(&MethodContext::default(), caller, meta());
        (self.authorizer.guard(methods)[name].handle)(params, bound).await
    }
}

type DispatchResult = std::result::Result<Json, ProtocolError>;

/// The method alone, answering `result`, and how often it was called.
fn table_for(name: &str, result: Json) -> (MethodTable, Rc<Cell<usize>>) {
    let calls = Rc::new(Cell::new(0));
    let seen = calls.clone();
    let method = Method::json(&params_of(&OPERATOR_MUTATION_CONTRACTS, name), move |_, _| {
        seen.set(seen.get() + 1);
        let result = result.clone();
        async move { Ok(result) }
    });
    (MethodTable::from_iter([(name.to_owned(), method)]), calls)
}

const WORKSPACE: &str = "11111111-1111-4111-8111-111111111111";
const INSTANCE: &str = "22222222-2222-4222-8222-222222222222";

/// `value` with the fields of `more`.
fn with(mut value: Json, more: Json) -> Json {
    let fields = value.as_object_mut().unwrap();
    fields.extend(more.as_object().unwrap().clone());
    value
}

fn target_and(ids: Json) -> Json {
    with(json!({ "workspaceId": WORKSPACE, "instanceId": INSTANCE }), ids)
}

/// packages/protocol/test/fixtures/operator-mutations.ts, as far as this suite calls it.
fn params(name: &str) -> Json {
    let guards = json!({
        "workflowId": "workflow",
        "workflowVersion": "1",
        "expectedWorkflowRevision": "digest",
        "expectedConfigGeneration": "generation",
    });
    let retry = json!({ "idempotencyKey": "retained-intent" });
    let own = match name {
        "operator.submitRequest" => {
            let command = with(json!({ "title": "Request", "body": "Work" }), guards);
            json!({ "command": command, "retry": retry })
        }
        "operator.admitRun" => json!({ "command": guards, "retry": retry }),
        "operator.admission" | "operator.reconcileAdmission" => {
            json!({ "operationId": "retry_11111111-1111-4111-8111-111111111111" })
        }
        "operator.cancel" => json!({ "runId": "run" }),
        "operator.continuation" | "operator.reconcileContinuation" => {
            json!({ "continuationId": "ct_22222222-2222-4222-8222-222222222222" })
        }
        "operator.revise" => json!({
            "command": {
                "target": {
                    "runId": "run",
                    "stepRunId": "step",
                    "requestId": "input",
                    "destinationId": "destination",
                    "expectedRevision": "revision",
                },
                "actionId": "changes",
                "payload": { "kind": "text", "text": "Correction" },
            },
            "retry": retry,
        }),
        other => panic!("no params for {other}"),
    };
    with(json!({ "target": target_and(json!({})) }), own)
}

#[test]
fn inventories_all_prepared_aliases_and_their_exact_grants() {
    let mut names: Vec<_> = GRANTS.iter().map(|(name, _)| *name).collect();
    names.sort_unstable();
    let schemas = OPERATOR_MUTATION_CONTRACTS.iter().map(|(name, _)| name);
    let mut contracts: Vec<_> = schemas.filter_map(|name| name.strip_suffix("/params")).collect();
    contracts.sort_unstable();
    assert_eq!(names, contracts);
    for (name, grants) in GRANTS {
        let operation = operation(name).unwrap();
        let mut needed: Vec<_> = operation.permission.into_iter().collect();
        needed.extend(operation.additional_permissions);
        assert_eq!(needed, grants, "{name}");
        assert_eq!(operation.resource, ResourceKind::Nothing, "{name}");
    }
}

#[test]
fn refuses_each_without_one_of_its_grants_before_malformed_input_diagnostics() {
    local(async {
        for (name, grants) in GRANTS {
            for missing in grants {
                let f = setup();
                let (methods, calls) = table_for(name, Json::Null);
                // Every unrelated permission is there: no other grant may stand in for the missing one.
                let caller = all_but(*missing);
                let malformed = json!({ "secret": "malformed-input-secret" });
                let refused = f.dispatch(&methods, &caller, name, malformed).await.unwrap_err();
                let forbidden = json!({ "code": "AUTH_FORBIDDEN", "message": "not permitted" });
                assert_eq!(to_value(&refused), forbidden, "{name} without {missing}");
                assert_eq!(calls.get(), 0);
                let denied = json!([{ "event": "authz.denied", "operation": name, "code": "AUTH_FORBIDDEN" }]);
                assert_includes(&f.records(), denied);
                assert!(!stringify(&f.records()).contains("malformed-input-secret"));
                // An embedder that calls a guarded method directly cannot pass by the check either.
                let direct = f.call(&methods, caller, name, json!({})).await;
                assert_eq!(code(direct), "AUTH_FORBIDDEN", "{name} without {missing}");
                assert_eq!(calls.get(), 0);
            }
        }
    });
}

#[test]
fn permits_diagnostics_with_exactly_its_operation_grants() {
    local(async {
        for (name, grants) in GRANTS {
            let f = setup();
            let (methods, calls) = table_for(name, Json::Null);
            let caller = principal(grants.iter().copied());
            let refused = f.dispatch(&methods, &caller, name, json!({})).await.unwrap_err();
            assert_eq!(refused.code, "PROTOCOL_MESSAGE", "{name}");
            assert_eq!(calls.get(), 0);
        }
    });
}

#[test]
fn advertises_each_only_when_every_operation_grant_is_held() {
    local(async {
        let names: Vec<_> = GRANTS.iter().map(|(name, _)| *name).collect();
        let hello = json!({
            "protocol": 1,
            "orreryVersion": "authority-test",
            "capabilities": names,
            "methods": names,
        });
        let any = params_of(&OPERATOR_MUTATION_CONTRACTS, "operator.cancel");
        let method = Method::json(&any, move |_, _| {
            let hello = hello.clone();
            async move { Ok(hello) }
        });
        let methods = MethodTable::from_iter([("hello".to_owned(), method)]);
        let f = setup();
        for (name, grants) in GRANTS {
            let check = async |caller: Principal, visible: bool| {
                let discovered = f.call(&methods, caller.clone(), "hello", json!({})).await.unwrap();
                for list in ["methods", "capabilities"] {
                    let listed = discovered[list].as_array().unwrap().contains(&json!(name));
                    assert_eq!(listed, visible, "{name} in {list}");
                }
                let permitted = f.authorizer.permitted_methods(&caller, [name]);
                assert_eq!(permitted, if visible { vec![name] } else { Vec::new() });
            };
            check(principal(grants.iter().copied()), true).await;
            for missing in grants {
                check(all_but(*missing), false).await;
            }
            check(principal([]), false).await;
        }
    });
}

fn expected_actor() -> Json {
    json!({
        "principal": "authenticated-operator",
        "kind": "credential",
        "credential": "authenticated-credential",
    })
}

/// What a caller may put beside a method's own parameters, and no record may repeat.
fn secrets() -> Json {
    json!({
        "retry": { "idempotencyKey": "raw-retry-key-secret" },
        "actor": { "principalId": "supplied-actor-secret" },
        "note": "note-secret",
        "reason": "reason-secret",
    })
}

struct Case {
    name: &'static str,
    params: Json,
    result: Json,
    target: Json,
}

fn cases() -> Vec<Case> {
    let supplied = json!({ "principalId": "supplied-actor-secret" });
    let target = target_and(json!({}));
    let answered = json!({ "runId": "run", "requestId": "input", "asOf": "2026-10-03T00:00:00.000Z" });
    let decided = |decision: Json| {
        with(
            json!({ "target": target }),
            with(secrets(), json!({ "decision": decision })),
        )
    };
    let mut submitted = with(params("operator.submitRequest"), secrets());
    submitted["command"]["body"] = json!("request-body-secret");
    submitted["command"]["actor"] = supplied.clone();
    submitted["command"]["vars"] = json!({ "runId": "payload-run-id-secret" });
    let mut revised = with(params("operator.revise"), secrets());
    revised["command"]["payload"] = json!({
        "kind": "values",
        "values": { "runId": "payload-run-id-secret", "actor": supplied },
    });
    revised["command"]["supersedesRevisionId"] = json!("prior-revision");
    vec![
        Case {
            name: "operator.submitRequest",
            params: submitted,
            result: json!({
                "state": "resolved",
                "operationId": "operation",
                "replayed": true,
                "result": {
                    "state": "accepted",
                    "admissionId": "admission",
                    "requestId": "request",
                    "runId": "run",
                    "body": "receipt-body-secret",
                },
            }),
            target: target_and(json!({
                "workflowId": "workflow",
                "operationId": "operation",
                "admissionId": "admission",
                "requestId": "request",
                "runId": "run",
            })),
        },
        Case {
            name: "operator.admitRun",
            params: with(params("operator.admitRun"), secrets()),
            result: json!({ "state": "in-progress", "operationId": "operation", "recovery": "inspect-or-retry" }),
            target: target_and(json!({ "workflowId": "workflow", "operationId": "operation" })),
        },
        Case {
            name: "operator.answer",
            params: decided(json!({
                "lifetime": "durable",
                "runId": "run",
                "stepRunId": "step",
                "requestId": "input",
                "optionId": "answer-text-secret",
                "resume": false,
                "note": "note-secret",
            })),
            result: answered.clone(),
            target: target_and(json!({ "runId": "run", "stepRunId": "step", "requestId": "input" })),
        },
        Case {
            name: "operator.answer",
            params: decided(json!({
                "lifetime": "live",
                "optionId": "answer-text-secret",
                "note": "note-secret",
                "live": {
                    "runId": "run",
                    "stepRunId": "step",
                    "requestId": "input",
                    "instanceId": "live-instance",
                    "sessionId": "session",
                    "turnId": "turn",
                    "invocationId": "invocation",
                },
            })),
            result: answered,
            target: target_and(json!({
                "runId": "run",
                "stepRunId": "step",
                "requestId": "input",
                "liveInstanceId": "live-instance",
                "sessionId": "session",
                "turnId": "turn",
                "invocationId": "invocation",
            })),
        },
        Case {
            name: "operator.continueRun",
            params: with(
                with(json!({ "target": target }), secrets()),
                json!({
                    "command": {
                        "runId": "run",
                        "expectedBoundary": "boundary-guard-secret",
                        "decision": { "requestId": "input", "optionId": "answer-text-secret", "note": "note-secret" },
                    },
                }),
            ),
            result: json!({
                "state": "resolved",
                "operationId": "operation",
                "replayed": false,
                "result": { "continuationId": "continuation", "runId": "run" },
            }),
            target: target_and(json!({
                "runId": "run",
                "requestId": "input",
                "operationId": "operation",
                "continuationId": "continuation",
            })),
        },
        Case {
            name: "operator.revise",
            params: revised,
            result: json!({
                "state": "resolved",
                "operationId": "operation",
                "replayed": true,
                "result": { "revisionId": "new-revision", "attemptId": "attempt", "payload": "receipt-body-secret" },
            }),
            target: target_and(json!({
                "runId": "run",
                "stepRunId": "step",
                "requestId": "input",
                "destinationId": "destination",
                "actionId": "changes",
                "supersedesRevisionId": "prior-revision",
                "operationId": "operation",
                "revisionId": "new-revision",
                "attemptId": "attempt",
            })),
        },
    ]
}

#[test]
fn records_only_the_authenticated_actor_and_allowlisted_ids() {
    local(async {
        for Case {
            name,
            params,
            result,
            target,
        } in cases()
        {
            let f = setup();
            let (methods, _) = table_for(name, result);
            f.call(&methods, everyone(), name, params).await.unwrap();
            let records = f.records();
            let expected = json!([{
                "event": "operation",
                "operation": name,
                "actor": expected_actor(),
                "outcome": "succeeded",
                "target": target,
            }]);
            assert_includes(&records, expected);
            assert_eq!(records[0]["target"], target, "{name}");
            assert!(!stringify(&records).contains("secret"), "{records}");
        }
    });
}

#[test]
fn retains_safe_correlation_ids_on_failed_and_denied_calls() {
    local(async {
        for name in [
            "operator.reconcileAdmission",
            "operator.reconcileContinuation",
            "operator.cancel",
        ] {
            let f = setup();
            let method = Method::json(&params_of(&OPERATOR_MUTATION_CONTRACTS, name), |_, _| async {
                let fault = ProtocolFault::new(ProtocolOnlyErrorCode::AuthForbidden, "exception-body-secret");
                Err(fault.into())
            });
            let methods = MethodTable::from_iter([(name.to_owned(), method)]);
            let called = f.call(&methods, everyone(), name, with(params(name), secrets())).await;
            assert_eq!(code(called), "AUTH_FORBIDDEN");
            let mut ids = params(name);
            ids.as_object_mut().unwrap().remove("target");
            let records = f.records();
            let [denied, operation] = &records.as_array().unwrap()[..] else {
                panic!("{records}")
            };
            for entry in [denied, operation] {
                assert_eq!(entry["actor"], expected_actor());
                assert_eq!(entry["target"], target_and(ids.clone()));
            }
            assert_eq!(denied["event"], "authz.denied");
            assert_eq!(operation["event"], "operation");
            assert!(!stringify(&records).contains("secret"), "{records}");
        }
    });
}

#[test]
fn does_not_mutation_audit_a_successful_read() {
    local(async {
        for name in ["operator.admission", "operator.continuation"] {
            let f = setup();
            let (methods, _) = table_for(name, json!({}));
            f.call(&methods, everyone(), name, params(name)).await.unwrap();
            assert_eq!(f.records(), json!([]), "{name}");
        }
    });
}
