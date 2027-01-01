//! `hook-operator-1943.test.ts`: an `orrery` hook's call goes through the guarded method table as the
//! principal that trusted the hook, with `via: { hook, delivery }` on its audit line and on the actor
//! the method sees. It is refused, audited and with nothing called, for a tool that is no read,
//! `cancel_run` or `pause`; for another run; for a principal with no current credential; and once the
//! trust or the credential changed, up to the guard's own last step. Who may trust an `mcp` hook is
//! tested in orrery-control.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::hook_credential::PrincipalsNow;
use orrery_auth::method::params_of;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{PrincipalKind, unrestricted};
use orrery_auth::resources::{PlanName, ResourceResolver, RunFacts};
use orrery_auth::{
    Authorizer, AuthorizerOptions, Method, MethodTable, Permission, Principal, bind_principal, principal_of,
};
use orrery_base::{AbortSignal, Json, Result, json};
use orrery_core::hooks::HookOrreryToolKind;
use orrery_hooks::hook_runner::HookHttpSent;
use orrery_hooks::hooks::{HookOrreryAnswer, HookOrreryCall, HookOrreryTarget, HookToolFailure};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::HookVia;
use orrery_protocol::generated::{
    OPERATOR_ARTIFACT_PARAMS_SCHEMA, OPERATOR_MUTATION_CONTRACTS, RUNS_CANCEL_PARAMS_SCHEMA,
};
use orrery_server::hook_operator::HookOperator;

use crate::support::run;

const RUN: &str = "run_01JF8Z6W3K2M4N5P6Q7R8S9T0V";
const OTHER: &str = "run_01JF8Z6W3K2M4N5P6Q7R8S9T0X";
const HOOK: &str = "workflow/flow/stop-on-fail";
const DELIVERY: &str = "hd_0123456789ABCDEFGHJKMNPQRS";
/// Synthetic: what a handler answers with, which nothing here may keep.
const CANARY: &str = "SYNTHETIC-CANARY-HOOK1943-d4Kx9Lq2";

struct Nothing;

#[async_trait(?Send)]
impl ResourceResolver for Nothing {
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
        true
    }
    async fn plan(&self, _: &str) -> Result<Option<PlanName>> {
        Ok(None)
    }
}

/// Alice's credential, with `hooks.trust` and `permissions`.
fn credential(id: &str, permissions: &[Permission]) -> Principal {
    let mut held = vec![Permission::HooksTrust];
    held.extend(permissions);
    Principal {
        id: "alice".to_owned(),
        kind: PrincipalKind::Credential,
        credential_id: Some(id.to_owned()),
        permissions: held.into_iter().collect(),
        scope: unrestricted(),
        secrets: None,
        capabilities: None,
        disclosures: None,
        feedback_secrets: None,
        expires_at: None,
        device: None,
        mobile_permissions: None,
    }
}

fn owner() -> Principal {
    credential("cred_alice_1", &[Permission::RunsControl, Permission::RunsRead])
}

fn call() -> HookOrreryCall {
    HookOrreryCall {
        principal_id: "alice".to_owned(),
        tool: "cancel_run".to_owned(),
        kind: HookOrreryToolKind::Run,
        arguments: json!({ "runId": RUN }).as_object().unwrap().clone(),
        target: HookOrreryTarget {
            workspace_id: "0b6f3c1e-4a1d-4c7e-9a52-2d6f0f8f9a11".to_owned(),
            instance_id: "1c7f4d2f-5b2e-4d8f-8a63-3e7f1f9f0b22".to_owned(),
        },
        run_id: Some(RUN.to_owned()),
        via: HookVia {
            hook: HOOK.to_owned(),
            delivery: DELIVERY.to_owned(),
        },
        confirm: Rc::new(|| true),
        signal: AbortSignal::never(),
    }
}

fn target() -> Json {
    json!({
        "workspaceId": "0b6f3c1e-4a1d-4c7e-9a52-2d6f0f8f9a11",
        "instanceId": "1c7f4d2f-5b2e-4d8f-8a63-3e7f1f9f0b22",
    })
}

fn via() -> Json {
    json!({ "hook": HOOK, "delivery": DELIVERY })
}

/// A daemon's guarded table and its audit log. `held` is what the credentials file holds now.
struct World {
    audit: Rc<MemoryAuditSink>,
    operator: HookOperator,
    /// Keeps the table that `operator` calls through.
    _methods: Rc<MethodTable>,
    /// Each method called: its name, its params and the actor it saw.
    called: Rc<RefCell<Vec<Json>>>,
    /// The answers its handlers had asked for before one of them dispatched on.
    lookups: Rc<Cell<usize>>,
}

/// What a test changes while a guarded handler waits.
type During = Rc<dyn Fn()>;

impl World {
    fn new(held: Rc<RefCell<Vec<Principal>>>, during: During) -> Self {
        let audit: Rc<MemoryAuditSink> = Rc::default();
        let authorizer = Authorizer::new(AuthorizerOptions {
            audit: Some(audit.clone()),
            ..AuthorizerOptions::new(Rc::new(Nothing), OwnershipStore::in_memory())
        });
        let called: Rc<RefCell<Vec<Json>>> = Rc::default();
        let lookups: Rc<Cell<usize>> = Rc::default();
        // The production shape: `operator.cancel` (resource `none`) dispatches to the guarded
        // `runs.cancel` with the same binding, as `invoke_legacy` does, after awaits of its own.
        let guarded: Rc<OnceCell<Weak<MethodTable>>> = Rc::default();
        let answering = |name: &'static str, schema| {
            let called = called.clone();
            Method::json(schema, move |params, ctx| {
                let called = called.clone();
                async move {
                    let actor = to_value(&ctx.mutation_actor);
                    called
                        .borrow_mut()
                        .push(json!({ "name": name, "params": params, "actor": actor }));
                    Ok(json!({ "text": CANARY }))
                }
            })
        };
        let table = guarded.clone();
        let looked = lookups.clone();
        let cancel = Method::json(
            &params_of(&OPERATOR_MUTATION_CONTRACTS, "operator.cancel"),
            move |params, invocation| {
                let (table, during, looked) = (table.clone(), during.clone(), looked.clone());
                async move {
                    looked.set(looked.get() + 1);
                    tokio::task::yield_now().await;
                    during();
                    tokio::task::yield_now().await;
                    let binding = principal_of(&invocation).unwrap();
                    let (principal, meta) = (binding.principal.clone(), binding.meta.clone());
                    let method = table.get().unwrap().upgrade().unwrap()["runs.cancel"].clone();
                    let mut params = params.as_object().unwrap().clone();
                    params.shift_remove("target");
                    (method.handle)(Json::Object(params), bind_principal(&invocation, principal, meta)).await
                }
            },
        );
        let methods: MethodTable = [
            ("runs.cancel", answering("runs.cancel", &RUNS_CANCEL_PARAMS_SCHEMA)),
            ("operator.cancel", cancel),
            (
                "operator.artifact",
                answering("operator.artifact", &OPERATOR_ARTIFACT_PARAMS_SCHEMA),
            ),
        ]
        .into_iter()
        .map(|(name, method)| (name.to_owned(), method))
        .collect();
        let methods = Rc::new(authorizer.guard(&methods));
        guarded.set(Rc::downgrade(&methods)).unwrap();
        // As a store that is read by principal, whatever it holds.
        let principals: PrincipalsNow = Rc::new(move |_| held.borrow().clone());
        World {
            operator: HookOperator {
                methods: Rc::downgrade(&methods),
                ctx: orrery_auth::MethodContext::default(),
                principals,
                authorizer,
            },
            _methods: methods,
            audit,
            called,
            lookups,
        }
    }

    fn holding(held: impl IntoIterator<Item = Principal>) -> Self {
        World::new(Rc::new(RefCell::new(held.into_iter().collect())), Rc::new(|| ()))
    }

    /// Whether an audit line has all of `named`.
    fn audited(&self, named: &Json) -> bool {
        let records = self.audit.records.borrow();
        let named = named.as_object().unwrap();
        records.iter().any(|record| {
            let record = to_value(record);
            named.iter().all(|(key, value)| record.get(key) == Some(value))
        })
    }

    #[track_caller]
    fn nothing_called(&self) {
        assert_eq!(*self.called.borrow(), [] as [Json; 0]);
    }
}

fn no(code: HookToolFailure) -> HookOrreryAnswer {
    HookOrreryAnswer::Refused {
        code,
        sent: HookHttpSent::No,
    }
}

fn answered() -> HookOrreryAnswer {
    HookOrreryAnswer::Answered {
        result: json!({ "text": CANARY }),
    }
}

#[test]
fn cancels_the_triggering_run_as_the_trusting_principal_with_the_hook_on_the_audit_line() {
    run(async {
        let world = World::holding([owner()]);
        let mut its = call();
        its.arguments.insert("reason".to_owned(), json!("policy"));
        assert_eq!(world.operator.execute(its).await, answered());
        let actor = json!({ "principalId": "alice", "credentialId": "cred_alice_1", "via": via() });
        let params = json!({ "runId": RUN, "reason": "policy" });
        assert_eq!(
            *world.called.borrow(),
            [json!({ "name": "runs.cancel", "params": params, "actor": actor })]
        );
        let actor = json!({ "principal": "alice", "kind": "credential", "credential": "cred_alice_1" });
        assert!(world.audited(&json!({
            "event": "operation",
            "operation": "operator.cancel",
            "transport": "hook",
            "actor": actor,
            "outcome": "succeeded",
            "via": via(),
        })));
        assert!(!world.audited(&json!({ "event": "authz.denied" })));
        // The answer goes back to the engine, which measures and drops it; the audit keeps ids.
        assert!(!stringify(&to_value(&*world.audit.records.borrow())).contains(CANARY));
    });
}

#[test]
fn refuses_another_run_and_a_run_tool_without_one_audited_with_nothing_called() {
    run(async {
        let world = World::holding([owner()]);
        let mut other = call();
        other.arguments.insert("runId".to_owned(), json!(OTHER));
        let refused = no(HookToolFailure::RunNotAllowed);
        assert_eq!(world.operator.execute(other).await, refused);
        let mut without = call();
        without.arguments.clear();
        without.run_id = None;
        assert_eq!(world.operator.execute(without).await, refused);
        world.nothing_called();
        for reason in ["hook-other-run", "hook-no-run"] {
            assert!(world.audited(&json!({
                "event": "authz.denied",
                "transport": "hook",
                "operation": "operator.cancel",
                "code": "AUTH_FORBIDDEN",
                "reason": reason,
                "via": via(),
            })));
        }
    });
}

#[test]
fn refuses_a_tool_that_is_not_a_read_or_cancel_run_whatever_kind_the_caller_says() {
    run(async {
        use HookOrreryToolKind::{Read, Run};
        let world = World::holding([owner()]);
        for (tool, kind) in [
            ("start_workflow", Run),
            ("respond_to_approval", Run),
            ("respond_to_approval", Read),
            ("cancel_run", Read),
            ("list_runs", Run),
            ("no_such_tool", Read),
        ] {
            let its = HookOrreryCall {
                tool: tool.to_owned(),
                kind,
                ..call()
            };
            let answer = world.operator.execute(its).await;
            assert_eq!(answer, no(HookToolFailure::ToolNotAllowed), "{tool}");
        }
        world.nothing_called();
        assert!(world.audited(&json!({ "event": "authz.denied", "reason": "hook-tool-not-allowed" })));
    });
}

#[test]
fn refuses_a_principal_with_no_current_credential_and_one_the_guard_would_refuse() {
    run(async {
        let nobody = World::holding([]);
        let forbidden = no(HookToolFailure::Forbidden);
        assert_eq!(nobody.operator.execute(call()).await, forbidden);
        assert!(nobody.audited(&json!({
            "event": "authn.denied",
            "code": "AUTH_INVALID",
            "reason": "hook-principal-not-current",
            "via": via(),
        })));
        let weak = World::holding([credential("cred_alice_1", &[Permission::RunsRead])]);
        assert_eq!(weak.operator.execute(call()).await, forbidden);
        weak.nothing_called();
        assert!(weak.audited(&json!({
            "event": "authz.denied",
            "reason": "hook-no-covering-credential",
            "via": via(),
        })));
    });
}

#[test]
fn calls_nothing_once_the_hooks_trust_changed() {
    run(async {
        let world = World::holding([owner()]);
        let its = HookOrreryCall {
            confirm: Rc::new(|| false),
            ..call()
        };
        assert_eq!(world.operator.execute(its).await, no(HookToolFailure::Untrusted));
        world.nothing_called();
        assert_eq!(world.lookups.get(), 0);
        assert!(world.audited(&json!({ "reason": "hook-trust-changed", "transport": "hook" })));
    });
}

#[test]
fn input_that_the_tool_does_not_take_and_a_method_that_is_not_served_are_the_tools_errors() {
    run(async {
        let world = World::holding([owner()]);
        let mut its = call();
        its.arguments.insert("extra".to_owned(), json!(1));
        assert_eq!(world.operator.execute(its).await, no(HookToolFailure::ToolError));
        let its = HookOrreryCall {
            tool: "list_runs".to_owned(),
            kind: HookOrreryToolKind::Read,
            arguments: orrery_base::JsonObject::new(),
            ..call()
        };
        assert_eq!(world.operator.execute(its).await, no(HookToolFailure::ToolError));
        world.nothing_called();
    });
}

#[test]
fn uses_the_first_credential_that_holds_hooks_trust_and_covers_the_call_alone() {
    run(async {
        let whole = |id| credential(id, &[Permission::RunsControl, Permission::RunsRead]);
        let viewer = credential("cred_viewer", &[Permission::RunsRead]);
        let trusting = credential("cred_trust_only", &[]);
        let world = World::holding([viewer, trusting, whole("cred_owner"), whole("cred_owner_2")]);
        assert_eq!(world.operator.execute(call()).await, answered());
        let called = world.called.borrow();
        let used: Vec<_> = called.iter().map(|its| &its["actor"]["credentialId"]).collect();
        assert_eq!(used, ["cred_owner"]);
    });
}

#[test]
fn never_adds_two_credentials_grants_nor_uses_one_without_hooks_trust_a_scoped_one_a_devices_or_anothers() {
    run(async {
        let mut control = owner();
        control.permissions.shift_remove(&Permission::HooksTrust);
        let mut scoped = owner();
        scoped.scope = from_value(json!({ "workflows": ["flow"], "runs": "all" })).unwrap();
        let mut device = owner();
        device.device = Some(from_value(json!({ "enrollmentId": "enr_1", "audience": "mobile" })).unwrap());
        let mut bobs = owner();
        bobs.id = "bob".to_owned();
        let world = World::holding([credential("cred_trust_only", &[]), control, scoped, device, bobs]);
        assert_eq!(world.operator.execute(call()).await, no(HookToolFailure::Forbidden));
        world.nothing_called();
        assert!(world.audited(&json!({ "reason": "hook-no-covering-credential" })));
    });
}

/// The engine's binding: the trust record read again at once, held to the grant it saw.
#[test]
fn a_trust_or_credential_that_goes_during_the_guards_awaits_never_reaches_the_inner_handler() {
    type Change = fn(&Cell<&str>, &RefCell<Vec<Principal>>);
    let changes: [(&str, Change); 4] = [
        ("trust revoked", |trust, _| trust.set("")),
        ("re-trusted to another digest", |trust, _| trust.set("another")),
        ("the credential revoked", |_, held| held.borrow_mut().clear()),
        ("the credential replaced", |_, held| {
            held.borrow_mut()[0].credential_id = Some("cred_alice_2".to_owned());
        }),
    ];
    for (name, change) in changes {
        run(async move {
            let trust = Rc::new(Cell::new("granted"));
            let held = Rc::new(RefCell::new(vec![owner()]));
            let (its_trust, its_held) = (trust.clone(), held.clone());
            let world = World::new(held, Rc::new(move || change(&its_trust, &its_held)));
            let its = HookOrreryCall {
                confirm: Rc::new(move || trust.get() == "granted"),
                ..call()
            };
            let answer = world.operator.execute(its).await;
            assert_eq!(answer, no(HookToolFailure::Untrusted), "{name}");
            assert_eq!(world.lookups.get(), 1, "{name}");
            world.nothing_called();
            assert!(
                world.audited(&json!({
                    "event": "authz.denied",
                    "transport": "hook",
                    "operation": "runs.cancel",
                    "code": "HOOK_UNTRUSTED",
                    "reason": "hook-trust-changed",
                    "via": via(),
                })),
                "{name}"
            );
            assert!(
                !world.audited(&json!({ "event": "operation", "outcome": "succeeded" })),
                "{name}"
            );
        });
    }
}

#[test]
fn a_read_has_the_same_last_check_and_its_answer_is_dropped_when_the_binding_goes() {
    run(async {
        let reader = || {
            World::holding([credential(
                "cred_alice_1",
                &[Permission::RunsRead, Permission::ArtifactsRead],
            )])
        };
        let read = |trusted: usize| {
            let asked = Cell::new(0);
            HookOrreryCall {
                tool: "get_artifact".to_owned(),
                kind: HookOrreryToolKind::Read,
                arguments: json!({ "runId": RUN, "artifactId": "art_1" })
                    .as_object()
                    .unwrap()
                    .clone(),
                confirm: Rc::new(move || {
                    asked.set(asked.get() + 1);
                    asked.get() <= trusted
                }),
                ..call()
            }
        };
        // Trusted when the executor asks first, gone when the guard asks last.
        let before = reader();
        assert_eq!(before.operator.execute(read(1)).await, no(HookToolFailure::Untrusted));
        before.nothing_called();
        assert!(before.audited(&json!({
            "event": "authz.denied",
            "operation": "operator.artifact",
            "code": "HOOK_UNTRUSTED",
            "via": via(),
        })));

        // Gone once the handler has answered.
        let after = reader();
        assert_eq!(after.operator.execute(read(2)).await, no(HookToolFailure::Untrusted));
        assert_eq!(after.called.borrow().len(), 1);
        assert!(!stringify(&to_value(&*after.audit.records.borrow())).contains(CANARY));

        let current = reader();
        assert_eq!(current.operator.execute(read(3)).await, answered());
        let called = current.called.borrow();
        assert_eq!(called.len(), 1);
        assert_eq!(called[0]["params"]["target"], target());
    });
}
