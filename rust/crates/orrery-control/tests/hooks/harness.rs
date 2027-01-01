//! The hooks model as the daemon calls it: its methods behind the real guard, with a permission, a
//! schema and a run's visibility checked for each call.

use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::audit::{AuditRecord, AuditTransport, MemoryAuditSink};
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::method::{Method, MethodContext, MethodTable};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{PresetName, PrincipalKind, unrestricted};
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_auth::{Authorizer, AuthorizerOptions, Permission, Principal, RequestMeta, bind_principal, principal_of};
use orrery_base::{Json, Result, Subscription, json};
use orrery_control::hooks_model::{HookActor, HooksModel, HooksModelOptions};
use orrery_core::config::parse_orrery_config;
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_core::workflow::WorkflowRegistry;
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::OrreryConfig;
use orrery_protocol::errors::wire_error;
use orrery_protocol::{
    HOOKS_DELIVERIES_LIST_PARAMS_SCHEMA, HOOKS_DELIVERIES_RETRY_PARAMS_SCHEMA, HOOKS_GET_PARAMS_SCHEMA,
    HOOKS_LIST_PARAMS_SCHEMA, HOOKS_REVOKE_PARAMS_SCHEMA, HOOKS_TEST_PARAMS_SCHEMA, HOOKS_TRUST_PARAMS_SCHEMA,
};
use orrery_run::generation::GenerationMaterial;
use orrery_testkit::TempWorkspace;

pub const RUN: &str = "run-hooks";
pub const NOTIFY: &str = "#!/bin/sh\necho notify\n";

/// A configuration with one program in its hooks directory, a workspace and an empty store, with the
/// `hooks` flag on.
pub struct Place {
    pub dir: TempWorkspace,
    _flag: OnlyFeatures,
}

impl Place {
    pub fn new() -> Self {
        let place = Place {
            dir: TempWorkspace::new(),
            _flag: only_features(&["hooks"]),
        };
        fs::create_dir_all(place.dir.join("workspace")).unwrap();
        place.program("notify.sh", NOTIFY);
        place
    }

    pub fn path(&self, relative: &str) -> String {
        self.dir.join(relative).to_str().unwrap().to_owned()
    }

    pub fn config_dir(&self) -> String {
        self.path("config")
    }

    pub fn program(&self, name: &str, text: &str) {
        let file = self.dir.write(&format!("config/hooks/{name}"), text);
        fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A configuration on this workspace that opts into hooks and declares these.
    pub fn config(&self, hooks: Json) -> OrreryConfig {
        let raw = json!({
            "version": 3,
            "experimental": { "hooks": true },
            "workspace": { "provider": "local", "root": self.path("workspace") },
            "hooks": { "list": hooks },
        });
        parse_orrery_config(&raw).unwrap()
    }
}

/// A generation of `config` that has no workflows.
pub fn generation(config: &OrreryConfig) -> Rc<GenerationMaterial> {
    generation_with(config, WorkflowRegistry::default())
}

pub fn generation_with(config: &OrreryConfig, workflows: WorkflowRegistry) -> Rc<GenerationMaterial> {
    let snapshot = json!({ "id": "gen-1", "savedRevision": "", "config": config, "workflows": [], "templates": [] });
    Rc::new(GenerationMaterial {
        snapshot: Rc::new(from_value(snapshot).unwrap()),
        agents: Rc::default(),
        workflows: Rc::new(workflows),
        templates: Rc::default(),
        executors: None,
    })
}

/// A store with one run, `RUN`, and nothing else.
pub struct Runs;

#[async_trait(?Send)]
impl ResourceResolver for Runs {
    async fn run(&self, run_id: &str) -> Result<Option<RunFacts>> {
        let created = json!({ "type": "run.created", "payload": { "workflowId": "build-app" } });
        Ok((run_id == RUN).then(|| RunFacts::of_first_event(&created).unwrap()))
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
}

/// A credential's principal that holds `permissions` everywhere.
pub fn credential(id: &str, permissions: &[Permission]) -> Principal {
    Principal {
        id: id.to_owned(),
        kind: PrincipalKind::Credential,
        credential_id: Some("cred12345678".to_owned()),
        permissions: permissions.iter().copied().collect(),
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

/// Who the tests ask as.
pub struct Principals {
    pub owner: Principal,
    /// Every read, configuration and runs, and some writes, but not `hooks.trust`.
    pub config_all: Principal,
    /// Reads configuration, and no run: hook definitions yes, run activity no.
    pub config_only: Principal,
    /// Reads runs, and no configuration.
    pub reader: Principal,
}

pub struct Served {
    pub model: Rc<HooksModel>,
    pub audit: Rc<MemoryAuditSink>,
    pub who: Principals,
    /// When each `hooks.changed` was said.
    pub changes: Rc<RefCell<Vec<String>>>,
    methods: MethodTable,
    authorizer: Rc<Authorizer>,
    _listening: Subscription,
}

impl Served {
    pub async fn new(options: HooksModelOptions) -> Self {
        let model = Rc::new(HooksModel::new(options));
        let audit = Rc::new(MemoryAuditSink::default());
        let ownership = OwnershipStore::in_memory();
        ownership.record(RUN, "laptop").unwrap();
        let authorizer = Authorizer::new(AuthorizerOptions {
            audit: Some(audit.clone()),
            ..AuthorizerOptions::new(Rc::new(Runs), ownership)
        });
        let rows = Rows {
            hooks: model.clone(),
            audit: audit.clone(),
        };
        let changes: Rc<RefCell<Vec<String>>> = Rc::default();
        let heard = changes.clone();
        let listening = model.on_change(move |change| heard.borrow_mut().push(change.at.clone()));
        Served {
            methods: authorizer.guard(&rows.table()),
            authorizer,
            model,
            audit,
            who: principals().await,
            changes,
            _listening: listening,
        }
    }

    /// What the daemon answers `who`, or its error as the wire has it: the permission is checked before
    /// the params are read.
    pub async fn call(&self, who: &Principal, method: &str, params: Json) -> std::result::Result<Json, Json> {
        let answer = async {
            let meta = RequestMeta::of(AuditTransport::Http);
            self.authorizer.check_operation(who, method, true, &meta)?;
            let ctx = bind_principal(&MethodContext::default(), who.clone(), meta);
            let method = &self.methods[method];
            let params = method.params.parse(&params)?;
            (method.handle)(params, ctx).await
        };
        answer.await.map_err(|error| to_value(&wire_error(&error)))
    }

    /// The answer to a call that succeeds, as the type its schema gives.
    pub async fn ask<T: orrery_schema::Parse>(&self, who: &Principal, method: &str, params: Json) -> T {
        let answer = self.call(who, method, params).await.unwrap();
        T::parse(&answer).unwrap()
    }

    /// Why a call is refused.
    pub async fn refusal(&self, who: &Principal, method: &str, params: Json) -> Json {
        self.call(who, method, params).await.expect_err("a refusal")
    }

    /// Review the hook, then trust exactly what the review showed.
    pub async fn trust(&self, hook_ref: &str) -> std::result::Result<Json, Json> {
        let review = self.review(hook_ref).await;
        let params = json!({ "hookRef": hook_ref, "reviewed": review });
        self.call(&self.who.owner, "hooks.trust", params).await
    }

    /// What the owner reviewed of the hook, as a trust request names it.
    pub async fn review(&self, hook_ref: &str) -> Json {
        let params = json!({ "hookRef": hook_ref });
        let answer = self.call(&self.who.owner, "hooks.trust", params).await.unwrap();
        let mut review = answer["review"].as_object().unwrap().clone();
        review.shift_remove("hookRef");
        review.shift_remove("programPath");
        Json::Object(review)
    }

    /// The audit lines of `operation`.
    pub fn audited(&self, operation: &str) -> Vec<AuditRecord> {
        let records = self.audit.records.borrow();
        let of_operation = |record: &&AuditRecord| record.operation.as_deref() == Some(operation);
        records.iter().filter(of_operation).cloned().collect()
    }

    pub fn audit_text(&self) -> String {
        stringify(&*self.audit.records.borrow())
    }
}

/// The hook methods, each called as the daemon's method table calls it.
#[derive(Clone)]
struct Rows {
    hooks: Rc<HooksModel>,
    audit: Rc<MemoryAuditSink>,
}

impl Rows {
    fn actor(&self, call: &MethodContext) -> HookActor {
        let bound = principal_of(call).unwrap();
        HookActor {
            principal: bound.principal.clone(),
            audit: self.audit.clone(),
            transport: bound.meta.transport,
        }
    }

    fn table(&self) -> MethodTable {
        let mut table = MethodTable::new();
        macro_rules! row {
            ($name:literal, $schema:ident, |$rows:ident, $params:ident, $call:ident| $answer:expr) => {
                let rows = self.clone();
                let method = Method::new(&$schema, move |$params, $call| {
                    let $rows = rows.clone();
                    async move { $answer.await }
                });
                table.insert($name.to_owned(), method);
            };
        }
        row!("hooks.list", HOOKS_LIST_PARAMS_SCHEMA, |rows, params, call| {
            rows.hooks.list(params, call.plan_run_visible.as_ref())
        });
        row!("hooks.get", HOOKS_GET_PARAMS_SCHEMA, |rows, params, call| {
            rows.hooks.get(params, call.plan_run_visible.as_ref())
        });
        row!(
            "hooks.deliveries.list",
            HOOKS_DELIVERIES_LIST_PARAMS_SCHEMA,
            |rows, params, call| { rows.hooks.deliveries(params, call.plan_run_visible.as_ref()) }
        );
        row!("hooks.trust", HOOKS_TRUST_PARAMS_SCHEMA, |rows, params, call| {
            rows.hooks.trust(params, rows.actor(&call))
        });
        row!("hooks.revoke", HOOKS_REVOKE_PARAMS_SCHEMA, |rows, params, call| {
            rows.hooks.revoke(params, rows.actor(&call))
        });
        row!("hooks.test", HOOKS_TEST_PARAMS_SCHEMA, |rows, params, call| {
            rows.hooks.test(params, call.plan_run_visible.as_ref())
        });
        row!(
            "hooks.deliveries.retry",
            HOOKS_DELIVERIES_RETRY_PARAMS_SCHEMA,
            |rows, params, call| { rows.hooks.retry(params, call.plan_run_visible.as_ref()) }
        );
        table
    }
}

/// Each as the daemon's credential store gives it back.
async fn principals() -> Principals {
    let credentials = CredentialStore::in_memory().unwrap();
    let issue = async |options: IssueOptions| {
        let issued = credentials.issue(options).await.unwrap();
        credentials.current(&issued.credential.id).unwrap()
    };
    let granted = |principal: &str, permissions: &[Permission]| IssueOptions {
        principal: principal.to_owned(),
        permissions: Some(permissions.to_vec()),
        scope: Some(unrestricted()),
        ..IssueOptions::default()
    };
    use Permission::*;
    Principals {
        owner: issue(IssueOptions {
            principal: "laptop".to_owned(),
            preset: Some(PresetName::Owner),
            ..IssueOptions::default()
        })
        .await,
        config_all: issue(granted("all-reader", &[ConfigRead, RunsRead, ConfigWrite, RunsControl])).await,
        config_only: issue(granted("config-reader", &[ConfigRead])).await,
        reader: issue(granted("reader", &[RunsRead])).await,
    }
}
