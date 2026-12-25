//! The guard over a table that answers everyone with everything, against the TypeScript's guard over the
//! same table: `rust/vectors/server/guard.rec.mjs`.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_auth::audit::{AuditTransport, MemoryAuditSink};
use orrery_auth::guard::SubscribeScope;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{DeviceBinding, MobilePermission, PrincipalKind};
use orrery_auth::resources::{PlanName, ResourceResolver, RunAccessKind, RunFacts};
use orrery_auth::{
    Authorizer, AuthorizerOptions, Method, MethodContext, MethodTable, Permission, Principal, RequestMeta,
    bind_principal,
};
use orrery_base::{ErrorCode, FakeClock, Json, JsonObject, OrreryError, Result, json};
use orrery_js::json::stringify;
use orrery_protocol::generated::PLANS_LIST_PARAMS_SCHEMA;
use orrery_vectors::{Answer, load};
use serde::Deserialize;

use crate::support::run;

/// What the recorder says of the store, of the methods and of who asks what.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Given {
    now: String,
    runs: IndexMap<String, Json>,
    owners: IndexMap<String, String>,
    inputs: IndexMap<String, String>,
    artifacts: IndexMap<String, String>,
    claims: IndexMap<String, String>,
    plans: Vec<Json>,
    rows: Vec<Json>,
    artifact_rows: IndexMap<String, Vec<Json>>,
    results: IndexMap<String, Json>,
    failures: IndexMap<String, (String, String, JsonObject)>,
    callers: IndexMap<String, Caller>,
    calls: Vec<(String, Json)>,
    pairs: Vec<(String, String)>,
    notified: Vec<(String, Json)>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Caller {
    id: String,
    permissions: Vec<Permission>,
    scope: Json,
    device: Option<DeviceBinding>,
    mobile_permissions: Option<Vec<MobilePermission>>,
}

impl Caller {
    fn principal(self) -> Principal {
        Principal {
            id: self.id,
            kind: PrincipalKind::Credential,
            credential_id: Some("cred-1".to_owned()),
            permissions: self.permissions.into_iter().collect(),
            scope: serde_json::from_value(self.scope).unwrap(),
            secrets: None,
            capabilities: None,
            disclosures: None,
            feedback_secrets: None,
            expires_at: None,
            device: self.device,
            mobile_permissions: self
                .mobile_permissions
                .map(|permissions| permissions.into_iter().collect()),
        }
    }
}

fn given() -> Rc<Given> {
    Rc::new(load("server/guard.given").cases()[0].answer.output())
}

/// What was asked of the resolver and of the methods, runs in a row on one line.
#[derive(Default)]
struct Asked(RefCell<Vec<String>>);

impl Asked {
    fn note(&self, line: String) {
        let mut lines = self.0.borrow_mut();
        match (line.strip_prefix("run "), lines.last_mut()) {
            (Some(run_id), Some(last)) if last.starts_with("run ") => {
                last.push(' ');
                last.push_str(run_id);
            }
            _ => lines.push(line),
        }
    }
}

struct Resolver(Rc<Given>, Rc<Asked>);

#[async_trait(?Send)]
impl ResourceResolver for Resolver {
    async fn run(&self, run_id: &str) -> Result<Option<RunFacts>> {
        self.1.note(format!("run {run_id}"));
        let Some(facts) = self.0.runs.get(run_id) else {
            return Ok(None);
        };
        if let Some(message) = facts.as_str() {
            return Err(OrreryError::plain(message));
        }
        let text = |key: &str| facts.get(key).map(|value| value.as_str().unwrap().to_owned());
        Ok(Some(RunFacts {
            workflow_id: text("workflowId").unwrap(),
            parent_run_id: text("parentRunId"),
            dry_run: facts.get("dryRun") == Some(&json!(true)),
            started_by: text("startedBy"),
            audience_run_id: text("audienceRunId"),
        }))
    }
    async fn input_run(&self, request_id: &str) -> Result<Option<String>> {
        self.1.note(format!("input {request_id}"));
        Ok(self.0.inputs.get(request_id).cloned())
    }
    async fn artifact_run(&self, artifact_id: &str) -> Result<Option<String>> {
        self.1.note(format!("artifact {artifact_id}"));
        Ok(self.0.artifacts.get(artifact_id).cloned())
    }
    async fn claim_run(&self, work_item_id: &str) -> Result<Option<String>> {
        self.1.note(format!("claim {work_item_id}"));
        Ok(self.0.claims.get(work_item_id).cloned())
    }
    fn workflow_exists(&self, _workflow_id: &str) -> bool {
        true
    }
    async fn plan(&self, id_or_key: &str) -> Result<Option<PlanName>> {
        self.1.note(format!("plan {id_or_key}"));
        let by = |key: &str| self.0.plans.iter().find(|plan| plan[key] == id_or_key);
        Ok(by("id").or_else(|| by("key")).map(|plan| PlanName {
            id: plan["id"].as_str().unwrap().to_owned(),
            key: plan["key"].as_str().unwrap().to_owned(),
        }))
    }
}

/// What a method of the table answers, whoever asks.
fn answer(given: &Given, method: &str, params: &Json) -> Result<Json> {
    let text = |key: &str| params.get(key).and_then(Json::as_str);
    let run_id = text("runId");
    let named = text("workflowId").or(text("id")).or(text("artifactId")).or(run_id);
    if let Some((code, message, details)) = given
        .failures
        .get(&format!("{method} {}", named.unwrap_or("undefined")))
    {
        return Err(OrreryError::new(ErrorCode::from(code.as_str()), message).with_details(details.clone()));
    }
    let count = |key: &str, otherwise: usize| {
        params
            .get(key)
            .map_or(otherwise, |value| value.as_u64().unwrap() as usize)
    };
    let (offset, limit) = (count("offset", 0), count("limit", 50));
    let paged = |rows: &[Json]| -> Vec<Json> { rows.iter().skip(offset).take(limit).cloned().collect() };
    if method == "runs.list" {
        let mut rows = given.rows.clone();
        if let Some(chosen) = params.get("runIds").and_then(Json::as_array) {
            rows.retain(|row| chosen.contains(&row["id"]));
        }
        if params.get("operations") == Some(&json!(true)) {
            rows.iter_mut().for_each(|row| row["operations"] = json!({ "cost": 1 }));
        }
        return Ok(json!({
            "runs": paged(&rows), "total": rows.len(), "asOf": given.now, "nextCursor": "the table's own",
        }));
    }
    if method == "artifacts.list" {
        let rows: Vec<Json> = match run_id {
            Some(run_id) => given.artifact_rows.get(run_id).cloned().unwrap_or_default(),
            None => given.artifact_rows.values().flatten().cloned().collect(),
        };
        let as_of = format!("{} {}", given.now, run_id.unwrap_or("undefined"));
        return Ok(json!({ "artifacts": paged(&rows), "total": rows.len(), "asOf": as_of }));
    }
    let result = given.results.get(method).cloned();
    Ok(result.unwrap_or_else(|| json!({ "ok": true })))
}

struct Setup {
    authorizer: Rc<Authorizer>,
    principal: Principal,
    asked: Rc<Asked>,
    audit: Rc<MemoryAuditSink>,
}

fn setup(given: &Rc<Given>, caller: &str) -> Setup {
    let asked = Rc::new(Asked::default());
    let ownership = OwnershipStore::in_memory();
    for (run_id, owner) in &given.owners {
        ownership.record(run_id, owner).unwrap();
    }
    let audit = Rc::new(MemoryAuditSink::default());
    let principal = given.callers[caller].clone().principal();
    let current = principal.clone();
    let now = orrery_js::date::parse(&given.now).unwrap();
    let authorizer = Authorizer::new(AuthorizerOptions {
        audit: Some(audit.clone()),
        clock: Rc::new(FakeClock::at(now)),
        current_principal: Some(Rc::new(move |_| Ok(current.clone()))),
        ..AuthorizerOptions::new(Rc::new(Resolver(given.clone(), asked.clone())), ownership)
    });
    Setup {
        authorizer,
        principal,
        asked,
        audit,
    }
}

fn table(given: &Rc<Given>, asked: &Rc<Asked>) -> MethodTable {
    let names = given.calls.iter().map(|(method, _)| method.clone());
    names
        .chain(["runs.list".to_owned()])
        .map(|name| {
            let (given, asked, method) = (given.clone(), asked.clone(), name.clone());
            // The params are not parsed here, so any schema will do.
            let method = Method::json(&PLANS_LIST_PARAMS_SCHEMA, move |params, _: MethodContext| {
                asked.note(format!("{method} {}", stringify(&params)));
                let answer = answer(&given, &method, &params);
                async move { answer }
            });
            (name, method)
        })
        .collect()
}

pub fn told(error: &OrreryError) -> Json {
    let fault = orrery_protocol::ProtocolFault::of(error);
    let code = fault.map_or(error.code().as_str(), |fault| fault.code.as_str());
    let mut told = json!({ "code": code, "message": error.message() });
    if let Some(details) = error.details() {
        told["details"] = Json::Object(details.clone());
    }
    told
}

#[derive(Deserialize)]
struct Asking {
    caller: String,
}

#[test]
fn takes_out_and_refuses_the_same_for_every_caller() {
    let given = given();
    load("server/guard.guarded").check_values(|case| {
        let Asking { caller } = case.input();
        let Setup {
            authorizer,
            principal,
            asked,
            audit,
        } = setup(&given, &caller);
        let guarded = authorizer.guard(&table(&given, &asked));
        let mut steps = Vec::new();
        for (method, params) in &given.calls {
            let meta = RequestMeta {
                remote: Some("127.0.0.1".to_owned()),
                ..RequestMeta::of(AuditTransport::Http)
            };
            let ctx = bind_principal(&MethodContext::default(), principal.clone(), meta);
            let mut step = match run((guarded[method].handle)(params.clone(), ctx)) {
                Ok(result) => json!({ "result": result }),
                Err(error) => json!({ "error": told(&error) }),
            };
            let records = audit.records.take();
            if !records.is_empty() {
                step["audit"] = json!(records);
            }
            step["asked"] = json!(asked.0.take());
            steps.push(step);
        }
        Answer::Output(stringify(&json!(steps)))
    });
}

#[test]
fn lets_the_same_callers_read_and_act_on_each_run() {
    let given = given();
    load("server/guard.access").check_values(|case| {
        let Asking { caller } = case.input();
        let Setup {
            authorizer,
            principal,
            asked,
            ..
        } = setup(&given, &caller);
        let runs = &authorizer.runs;
        let names: Vec<&str> = given.runs.keys().map(String::as_str).chain(["gone", ""]).collect();
        run(async {
            let mut may = Vec::new();
            for kind in [RunAccessKind::Read, RunAccessKind::Act] {
                let mut allowed = Vec::new();
                for id in &names {
                    if runs.allows(&principal, id, kind).await.unwrap() {
                        allowed.push((*id).to_owned());
                    }
                }
                may.push(allowed);
            }
            let named = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>();
            let mut all = Vec::new();
            for (ids, kind) in [
                (vec![], RunAccessKind::Read),
                (named(&["mine", "mine-child"]), RunAccessKind::Act),
                (named(&["mine", "memory"]), RunAccessKind::Read),
                (named(&["mine", "memory"]), RunAccessKind::Act),
                (named(&["mine", "theirs"]), RunAccessKind::Read),
                (named(&["mine", "broken"]), RunAccessKind::Read),
                (may[0].clone(), RunAccessKind::Read),
                (may[1].clone(), RunAccessKind::Act),
            ] {
                all.push(runs.allows_all(&principal, &ids, kind).await.unwrap());
            }
            let mut dry = Vec::new();
            for id in &names {
                if runs.dry_run(id).await {
                    dry.push(*id);
                }
            }
            let asked = asked.0.take();
            let told = json!({ "read": may[0], "act": may[1], "all": all, "dry": dry, "asked": asked });
            Answer::Output(stringify(&told))
        })
    });
}

#[test]
fn finds_the_same_runs_within_another() {
    let given = given();
    load("server/guard.within").check_values(|_| {
        let Setup { authorizer, .. } = setup(&given, "owner");
        let mut within = Vec::new();
        for (run_id, ancestor) in &given.pairs {
            within.push(run(authorizer.runs.within(run_id, ancestor)));
        }
        Answer::Output(stringify(&json!(within)))
    });
}

#[test]
fn sends_the_same_notifications_to_every_caller() {
    let given = given();
    load("server/guard.notified").check_values(|case| {
        let Asking { caller } = case.input();
        let Setup {
            authorizer,
            principal,
            audit,
            ..
        } = setup(&given, &caller);
        run(async {
            let (mut sent, mut invalidated) = (Vec::new(), Vec::new());
            for (method, params) in &given.notified {
                let invalidates = authorizer.allows_mobile_invalidation(&principal, method, params);
                invalidated.push(invalidates.await.unwrap());
                let projected = authorizer.project_notification(&principal, method, params);
                sent.push(projected.await.unwrap().map(|params| params.into_owned()));
            }
            let mut subscribed = Vec::new();
            for run_id in [
                None,
                Some("mine"),
                Some("mine-grandchild"),
                Some("theirs"),
                Some("memory"),
                Some("gone"),
            ] {
                let meta = RequestMeta::of(AuditTransport::Socket);
                let scope = authorizer.subscribe_scope(&principal, run_id, &meta).await;
                subscribed.push(match scope {
                    Ok(SubscribeScope::Replay) => json!("replay"),
                    Ok(SubscribeScope::Silent) => json!("silent"),
                    Err(error) => told(&error),
                });
            }
            let audit = audit.records.take();
            let told = json!({ "sent": sent, "invalidated": invalidated, "subscribed": subscribed, "audit": audit });
            Answer::Output(stringify(&told))
        })
    });
}

#[test]
fn reads_the_same_facts_from_the_beginning_of_a_run() {
    load("server/guard.facts").check_values(|case| {
        let facts = RunFacts::of_first_event(&case.input::<Json>());
        let told = facts.map(|facts| {
            let mut told = json!({ "workflowId": facts.workflow_id });
            let texts = [
                ("parentRunId", facts.parent_run_id),
                ("startedBy", facts.started_by),
                ("audienceRunId", facts.audience_run_id),
            ];
            for (key, text) in texts {
                if let Some(text) = text {
                    told[key] = json!(text);
                }
            }
            if facts.dry_run {
                told["dryRun"] = json!(true);
            }
            told
        });
        Answer::Output(stringify(&json!(told)))
    });
}
