//! `agents.list` with pools of remotes behind it, asked through the guard, against the TypeScript's:
//! `rust/vectors/server/pools.rec.mjs`. From packages/daemon/test/agents-list-pools-1237.test.ts.

use std::rc::Rc;

use orrery_auth::audit::{AuditTransport, MemoryAuditSink};
use orrery_auth::engine::EngineSource;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::PrincipalKind;
use orrery_auth::{Authorizer, AuthorizerOptions, MethodContext, Permission, Principal, RequestMeta, bind_principal};
use orrery_base::{ErrorCode, FakeClock, Json, OrreryError, json};
use orrery_engine::session_slots::{SessionSlotCaps, SessionSlotRequest};
use orrery_js::json::stringify;
use orrery_model::OrreryConfig;
use orrery_model::features::only_features;
use orrery_protocol::{DaemonCapability, PROTOCOL_VERSION, ProtocolFault, ProtocolOnlyErrorCode};
use orrery_reads::agent_model::{AgentModel, AgentModelOptions, LearnedCap};
use orrery_schema::Parse as _;
use orrery_server::{MethodSources, dispatch, methods_for};
use orrery_store::memory_stores;
use orrery_vectors::{Answer, load};
use serde::Deserialize;

use crate::guard::told;
use crate::support::run;
use crate::world::{NoAgents, bare_engine};

const NOW: &str = "2026-03-01T10:00:00.000Z";

#[derive(Deserialize)]
struct Asked {
    flags: Vec<String>,
    config: Option<Json>,
    /// The remote of each slot that is held; null for one of this machine's own.
    held: Vec<Option<String>>,
    /// What the credential could do when the call was bound. Absent without a guard.
    bound: Option<Vec<Permission>>,
    now: Now,
    method: Option<String>,
}

/// What the recheck of the credential gives.
#[derive(Clone, Deserialize)]
#[serde(untagged)]
enum Now {
    Fails(String),
    Is {
        permissions: Option<Vec<Permission>>,
        principal: Option<String>,
    },
}

impl Now {
    fn failure(name: &str) -> OrreryError {
        match name {
            "required" => ProtocolFault::new(ProtocolOnlyErrorCode::AuthRequired, "a credential is needed").into(),
            "invalid" => ProtocolFault::new(ProtocolOnlyErrorCode::AuthInvalid, "the credential was revoked").into(),
            "forbidden" => ProtocolFault::new(ProtocolOnlyErrorCode::AuthForbidden, "the credential may not").into(),
            "otherwise" => OrreryError::new(ErrorCode::NotSupported, "the credentials could not be read"),
            _ => OrreryError::plain("the credentials could not be read"),
        }
    }
}

fn who(permissions: &[Permission], id: &str) -> Principal {
    Principal {
        id: id.to_owned(),
        kind: PrincipalKind::Credential,
        credential_id: Some("cred-operator".to_owned()),
        permissions: permissions.iter().copied().collect(),
        scope: serde_json::from_value(json!({ "workflows": "*", "runs": "all" })).unwrap(),
        secrets: None,
        capabilities: None,
        disclosures: None,
        feedback_secrets: None,
        expires_at: None,
        device: None,
        mobile_permissions: None,
    }
}

async fn answered(asked: Asked) -> Json {
    let flags: Vec<&str> = asked.flags.iter().map(String::as_str).collect();
    let _flags = only_features(&flags);
    let clock = Rc::new(FakeClock::at(orrery_js::date::parse(NOW).unwrap()));
    let orchestrator = bare_engine(memory_stores(Some(clock.clone())), clock.clone());
    let mut held = Vec::new();
    for remote_id in asked.held {
        let request = SessionSlotRequest {
            remote_id,
            ..SessionSlotRequest::new("worker", "local", SessionSlotCaps::default)
        };
        held.push(orchestrator.session_slots.acquire(request).await.unwrap());
    }
    let config = asked
        .config
        .map(|config| Rc::new(OrreryConfig::parse(&config).unwrap()));
    let model = AgentModel::new(AgentModelOptions {
        orchestrator: orchestrator.clone(),
        session_factory: Rc::new(|| Rc::new(NoAgents)),
        session_slots: orchestrator.session_slots.clone(),
        logger: None,
        reads: None,
        clock: None,
        pools: config.map(|config| Rc::new(move || config.clone()) as Rc<_>),
        // Box-b has answered with a cap of 2, box-c with none; box-a has not answered yet.
        remote_cap: Some(Rc::new(|id| match id {
            "box-b" => Some(LearnedCap { cap: Some(2) }),
            "box-c" => Some(LearnedCap { cap: None }),
            _ => None,
        })),
    });
    let table = methods_for(&Rc::new(MethodSources {
        agents: Some(Rc::new(model)),
        ..MethodSources::new("0.0.0-test", vec![DaemonCapability::RunsRead])
    }));

    let method = asked.method.unwrap_or("agents.list".to_owned());
    let params = match method.as_str() {
        "hello" => json!({ "client": "t", "protocol": PROTOCOL_VERSION }),
        _ => json!({}),
    };
    let Some(bound) = asked.bound else {
        let text = stringify(&json!({ "kind": "request", "id": 1, "method": method, "params": params }));
        return json!({ "unguarded": dispatch(&text, &table, MethodContext::default(), None).await });
    };
    let audit = Rc::new(MemoryAuditSink::default());
    let (now, first) = (asked.now, bound.clone());
    let current = move |_: &Principal| match &now {
        Now::Fails(name) => Err(Now::failure(name)),
        Now::Is { permissions, principal } => Ok(who(
            permissions.as_ref().unwrap_or(&first),
            principal.as_deref().unwrap_or("operator"),
        )),
    };
    let authorizer = Authorizer::new(AuthorizerOptions {
        audit: Some(audit.clone()),
        clock,
        current_principal: Some(Rc::new(current)),
        ..AuthorizerOptions::new(EngineSource::new(orchestrator), OwnershipStore::in_memory())
    });
    let ctx = bind_principal(
        &MethodContext::default(),
        who(&bound, "operator"),
        RequestMeta::of(AuditTransport::Http),
    );
    let mut answer = match (authorizer.guard(&table)[&method].handle)(params, ctx).await {
        Ok(result) => json!({ "result": result }),
        Err(error) => json!({ "error": told(&error) }),
    };
    let records = audit.records.take();
    if !records.is_empty() {
        answer["audit"] = json!(records);
    }
    answer
}

#[test]
fn shows_the_pools_to_whoever_may_read_the_configuration_now() {
    load("server/pools.asked").check_values(|case| Answer::Output(stringify(&run(answered(case.input())))));
}
