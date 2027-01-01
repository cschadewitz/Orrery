//! The decision whether an `mcp` hook may use a catalog server (#1943): one current credential of the
//! trusting principal, holding `hooks.trust`, covers the server as it is defined and every secret its `env`
//! names; audited; and the leave is held to that credential.
//!
//! `packages/daemon/test/hook-credential-1943.test.ts`, and the same decision beside the TypeScript's.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::hook_credential::{
    HookServerSecret, HookServerUse, HookServerUseAuthority, hook_credential_now, hook_credentials,
};
use orrery_auth::principal::{Grant, PrincipalKind, unrestricted};
use orrery_auth::{Permission, Principal};
use orrery_js::json::{self, Value};
use orrery_vectors::load;
use pretty_assertions::assert_eq;
use serde::de::DeserializeOwned;
use serde_json::json;

use crate::support::records;

const DELIVERY: &str = "hd_0123456789ABCDEFGHJKMNPQRS";

fn read<T: DeserializeOwned>(value: &Value) -> T {
    json::from_value(value.clone()).unwrap()
}

fn binding() -> String {
    format!("h1:{}", "a".repeat(32))
}

fn definition() -> String {
    format!("m1:{}", "b".repeat(32))
}

/// One that covers the server `pager` and its secret `token`.
fn credential(id: &str) -> Principal {
    let pager = json!([{
        "kind": "mcpServer", "id": "pager", "host": "local", "binding": binding(), "definition": definition(),
    }]);
    let token = json!([{ "secret": "token", "provider": "env", "host": "local", "binding": binding() }]);
    Principal {
        id: "alice".to_owned(),
        kind: PrincipalKind::Credential,
        credential_id: Some(id.to_owned()),
        permissions: read(&json!(["hooks.trust", "capabilities.use", "secrets.use"])),
        scope: unrestricted(),
        secrets: Some(read(&token)),
        capabilities: Some(read(&pager)),
        disclosures: None,
        feedback_secrets: None,
        expires_at: None,
        device: None,
        mobile_permissions: None,
    }
}

fn use_() -> HookServerUse {
    HookServerUse {
        principal_id: "alice".to_owned(),
        hook_ref: "daemon/page".to_owned(),
        delivery_id: DELIVERY.to_owned(),
        server: "pager".to_owned(),
        host_id: "local".to_owned(),
        host_binding: binding(),
        definition: definition(),
        trusted_executable: true,
        secrets: vec![HookServerSecret {
            secret: "token".to_owned(),
            provider: "env",
        }],
        run_id: None,
    }
}

/// The decision over credentials that a test can take away again, and its audit log.
struct Held {
    credentials: Rc<RefCell<Vec<Principal>>>,
    audit: Rc<MemoryAuditSink>,
    authority: HookServerUseAuthority,
}

fn holding(credentials: impl IntoIterator<Item = Principal>) -> Held {
    let credentials = Rc::new(RefCell::new(credentials.into_iter().collect::<Vec<_>>()));
    let audit: Rc<MemoryAuditSink> = Rc::default();
    let held = credentials.clone();
    let authority = HookServerUseAuthority {
        principals: Rc::new(move |_| held.borrow().clone()),
        audit: Some(audit.clone()),
    };
    Held {
        credentials,
        audit,
        authority,
    }
}

#[test]
fn grants_on_one_covering_credential_and_audits_the_server_and_its_secrets_by_id() {
    let held = holding([credential("c1")]);
    let in_run = HookServerUse {
        run_id: Some("run_1".to_owned()),
        ..use_()
    };
    assert!(held.authority.decide(in_run).is_some());
    let actor = json!({ "principal": "alice", "kind": "credential" });
    let record = |event: &str, named: &str, id: &str| {
        json!({
            "event": event,
            "transport": "hook",
            "actor": actor,
            "target": { "hook": "daemon/page", "delivery": DELIVERY, "runId": "run_1", named: id },
            "outcome": "succeeded",
        })
    };
    assert_eq!(
        records(&held.audit),
        [
            record("capability.use", "mcpServers", "pager"),
            record("secret.use", "secrets", "token")
        ]
    );
}

#[test]
fn refuses_a_credential_that_lacks_any_part_of_it() {
    let base = || credential("c1");
    let narrowed = json!({ "workflows": ["flow"], "runs": "all" });
    let lacking = [
        (
            "without hooks.trust",
            Principal {
                permissions: read(&json!(["capabilities.use", "secrets.use"])),
                ..base()
            },
        ),
        (
            "with a narrowed scope",
            Principal {
                scope: read(&narrowed),
                ..base()
            },
        ),
        (
            "of another principal",
            Principal {
                id: "bob".to_owned(),
                ..base()
            },
        ),
        (
            "without the server",
            Principal {
                capabilities: Some(Grant::Only(vec![])),
                ..base()
            },
        ),
        (
            "without the secret",
            Principal {
                secrets: Some(Grant::Only(vec![])),
                ..base()
            },
        ),
    ];
    for (name, credential) in lacking {
        let held = holding([credential]);
        assert!(held.authority.decide(use_()).is_none(), "{name}");
        let [record] = &records(&held.audit)[..] else {
            panic!("{name}: not one record")
        };
        assert_eq!(
            (&record["event"], &record["outcome"], &record["code"]),
            (&json!("capability.use"), &json!("denied"), &json!("AUTH_FORBIDDEN")),
            "{name}"
        );
    }
}

#[test]
fn refuses_another_definition_and_a_program_others_could_change_under_a_grant_naming_the_server() {
    let held = holding([credential("c1")]);
    let edited = HookServerUse {
        definition: format!("m1:{}", "c".repeat(32)),
        ..use_()
    };
    assert!(held.authority.decide(edited).is_none());
    let untrusted = HookServerUse {
        trusted_executable: false,
        ..use_()
    };
    assert!(held.authority.decide(untrusted).is_none());
}

#[test]
fn never_adds_two_credentials_grants_together() {
    let server = Principal {
        secrets: Some(Grant::Only(vec![])),
        ..credential("server")
    };
    let secret = Principal {
        capabilities: Some(Grant::Only(vec![])),
        ..credential("secret")
    };
    let held = holding([server, secret]);
    assert!(held.authority.decide(use_()).is_none());
    assert_eq!(
        records(&held.audit)[0]["reason"],
        "no single credential grants the server and its secrets"
    );
}

#[test]
fn holds_the_call_to_the_credential_chosen_and_never_swaps_another_in() {
    let held = holding([credential("c1"), credential("c2")]);
    let leave = held.authority.decide(use_()).expect("granted");
    assert!(leave.still());
    held.credentials.borrow_mut().remove(0);
    assert!(!leave.still());
}

#[test]
fn a_hook_is_acted_for_only_by_its_principals_own_credentials_that_may_trust_hooks() {
    let bob = Principal {
        id: "bob".to_owned(),
        ..credential("c1")
    };
    let mut reader = credential("c2");
    reader.permissions.shift_remove(&Permission::HooksTrust);
    let held = holding([bob, reader, credential("c3"), credential("c4")]);
    let principals = &held.authority.principals;
    let ids = |held: Vec<Principal>| held.into_iter().map(|p| p.credential_id.unwrap()).collect::<Vec<_>>();
    assert_eq!(ids(hook_credentials(principals, "alice")), ["c3", "c4"]);
    assert!(hook_credential_now(principals, &credential("c4")).is_some());
    assert!(hook_credential_now(principals, &credential("c2")).is_none());
}

fn principal(its: &Value) -> Principal {
    Principal {
        id: read(&its["id"]),
        kind: PrincipalKind::Credential,
        credential_id: its.get("credentialId").map(read),
        permissions: read(&its["permissions"]),
        scope: read(&its["scope"]),
        secrets: its.get("secrets").map(read),
        capabilities: its.get("capabilities").map(read),
        disclosures: None,
        feedback_secrets: None,
        expires_at: None,
        device: its.get("device").map(read),
        mobile_permissions: None,
    }
}

fn asked(use_: &Value) -> HookServerUse {
    let secret = |named: &Value| HookServerSecret {
        secret: read(&named["secret"]),
        provider: if named["provider"] == "env" { "env" } else { "file" },
    };
    HookServerUse {
        principal_id: read(&use_["principalId"]),
        hook_ref: read(&use_["hookRef"]),
        delivery_id: read(&use_["deliveryId"]),
        server: read(&use_["server"]),
        host_id: read(&use_["hostId"]),
        host_binding: read(&use_["hostBinding"]),
        definition: read(&use_["definition"]),
        trusted_executable: read(&use_["trustedExecutable"]),
        secrets: use_["secrets"].as_array().unwrap().iter().map(secret).collect(),
        run_id: use_.get("runId").map(read),
    }
}

#[test]
fn a_use_is_decided_and_audited_as_in_typescript_and_its_leave_ends_with_it() {
    load("auth/hook-credential.server").check(|case| {
        let input = json::parse(&case.input).unwrap();
        let held = |name: &str| -> Vec<Principal> { input[name].as_array().unwrap().iter().map(principal).collect() };
        let now = Rc::new(RefCell::new(held("held")));
        let asked_for: Rc<RefCell<Vec<String>>> = Rc::default();
        let audit: Rc<MemoryAuditSink> = Rc::default();
        let (credentials, ids) = (now.clone(), asked_for.clone());
        let authority = HookServerUseAuthority {
            principals: Rc::new(move |id| {
                ids.borrow_mut().push(id.to_owned());
                credentials.borrow().clone()
            }),
            audit: Some(audit.clone()),
        };
        let leave = authority.decide(asked(&input["use"]));
        *now.borrow_mut() = held("later");
        let still = leave.as_ref().map(|leave| leave.still());
        orrery_vectors::Answer::json(&json!({
            "granted": leave.is_some(),
            "still": still,
            "records": records(&audit),
            "read": *asked_for.borrow(),
        }))
    });
}
