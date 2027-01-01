//! `hook-trust-1934.test.ts`: the `hooks.trust` permission, the trust and revoke acts it allows, their
//! audit lines, that applying a configuration never grants trust, and the attention items for untrusted
//! hooks. With the two cases of `hook-operator-1943.test.ts` on who may trust an `mcp` hook.

use std::cell::RefCell;
use std::collections::HashMap;
use std::iter;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::configuration_generation::{
    ConfigurationGenerations, GenerationAdmission, GenerationAssets, GenerationOptions, GenerationStore,
};
use orrery_admission::launch::LaunchCheck;
use orrery_auth::audit::{AuditSink, AuditTransport, FileAuditSink, MemoryAuditSink};
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::errors::code_of;
use orrery_auth::principal::{
    AnyCapability, CapabilityGrantEntry, CapabilityKind, Grant, PresetName, ResourceScope, RunScope, True,
    owner_preset_permissions,
};
use orrery_auth::{Permission, Principal, holds};
use orrery_base::{ErrorCode, FakeClock, Json, LogLevel, Result, json};
use orrery_config::config_model::{ConfigModel, ConfigModelOptions};
use orrery_control::reads::ActiveGenerations;
use orrery_core::features::only_features;
use orrery_core::hooks::{DeclaredHook, HookOrigin, daemon_hooks, hook_ref, hook_source_id};
use orrery_core::workflow::WorkflowRegistry;
use orrery_js::json::{parse, to_value};
use orrery_model::{HookDefinition, OrreryConfig};
use orrery_protocol::generated::config::ConfigApplyResultOutcome;
use orrery_protocol::{ConfigApplyParams, ConfigDocument, ConfigSetParams};
use orrery_reads::hook_trust::{
    HookTrustActs, HookTrustContext, HookTrustRequest, hook_trust_context, revoke_hook_as, trust_hook_as,
};
use orrery_reads::hook_trust_attention::{HookTrustAttention, HookTrustAttentionItem, HookTrustAttentionOptions};
use orrery_run::generation::{GenerationMaterial, WorkspaceInputs};
use orrery_run::orchestrator::StartRunOptions;
use orrery_schema::Parse as _;
use orrery_store::{
    HookTrustCheck, HookTrustRecord, HookTrustReview, HookTrustStoreOptions, HookUntrustedReason,
    InMemoryWorkflowVersionStore, open_hook_trust_store,
};
use orrery_testkit::{Lines, assert_includes, local};

use crate::harness::{Place, credential};

const AT: &str = "2026-12-10T00:00:00.000Z";
const AT_MS: i64 = 1_796_860_800_000;

/// The configuration, the trust store and the audit log the acts are made on.
struct Trust {
    place: Place,
    acts: HookTrustActs,
    audit: Rc<MemoryAuditSink>,
}

/// A hook of a configuration, and what the owner saw of it when they reviewed it.
struct Reviewed {
    hook: DeclaredHook,
    context: HookTrustContext,
    review: HookTrustReview,
}

impl Reviewed {
    fn request(&self) -> HookTrustRequest<'_> {
        HookTrustRequest {
            hook: &self.hook,
            context: &self.context,
            reviewed: &self.review,
        }
    }
}

impl Trust {
    fn new() -> Self {
        let place = Place::new();
        place.program("audit.sh", "#!/bin/sh\necho audit\n");
        let options = HookTrustStoreOptions {
            // The capability catalog has one server.
            server_definition: Some(Rc::new(|server| (server == "pager").then(|| "m1:pager".to_owned()))),
            ..HookTrustStoreOptions::default()
        };
        let store = open_hook_trust_store(&place.path("store"), options).unwrap();
        let audit = Rc::new(MemoryAuditSink::default());
        let acts = HookTrustActs {
            store: Rc::new(store),
            audit: audit.clone(),
            transport: AuditTransport::Socket,
            clock: Some(Rc::new(FakeClock::at(AT_MS))),
        };
        Trust { place, acts, audit }
    }

    /// The first hook of `config`, reviewed by the owner now.
    async fn review(&self, config: &OrreryConfig) -> Reviewed {
        self.review_of(first_hook(config), config).await
    }

    async fn review_of(&self, hook: DeclaredHook, config: &OrreryConfig) -> Reviewed {
        let context = hook_trust_context(config, &self.place.config_dir());
        let review = self.acts.store.inspect(context.subject(&hook)).await.unwrap();
        Reviewed { hook, context, review }
    }

    /// The owner trusts the first hook of `config` as it is now.
    async fn trust(&self, config: &OrreryConfig) -> HookTrustRecord {
        let reviewed = self.review(config).await;
        trust_hook_as(&owner(), reviewed.request(), &self.acts).await.unwrap()
    }

    /// Why the first hook of `config` does not run now.
    async fn untrusted(&self, config: &OrreryConfig) -> Option<HookUntrustedReason> {
        let context = hook_trust_context(config, &self.place.config_dir());
        let check = self.acts.store.check(&first_hook(config), &context.variables).await;
        match check.unwrap() {
            HookTrustCheck::Trusted(_) => None,
            HookTrustCheck::Untrusted { r#ref, reason } => {
                assert_eq!(r#ref, "daemon/notify");
                Some(reason)
            }
        }
    }

    async fn trusted_refs(&self) -> Vec<String> {
        let records = self.acts.store.records().await.unwrap();
        records.into_iter().map(|record| record.r#ref).collect()
    }

    /// Each audit line's event, operation, outcome, code and target.
    fn audited(&self) -> Vec<Json> {
        let line = |record| {
            let record = to_value(record);
            let field = |name: &str| record.get(name).cloned().unwrap_or(Json::Null);
            json!([
                field("event"),
                field("operation"),
                field("outcome"),
                field("code"),
                field("target")
            ])
        };
        self.audit.records.borrow().iter().map(line).collect()
    }
}

fn first_hook(config: &OrreryConfig) -> DeclaredHook {
    daemon_hooks(config.hooks.as_ref()).remove(0)
}

fn owner() -> Principal {
    credential("laptop", &[Permission::HooksTrust])
}

fn notify() -> Json {
    json!({
        "id": "notify",
        "event": "run.finished",
        "command": {
            "program": "${ORRERY_HOOKS_DIR}/notify.sh",
            "interpreter": "/bin/sh",
            "args": ["--secret-arg-canary"],
        },
        "env": { "TOKEN_CANARY": "literal-env-canary" },
    })
}

mod the_permission {
    use super::*;

    #[test]
    fn is_in_the_owner_preset_only_and_only_while_the_flag_is_on() {
        let _on = only_features(&["hooks"]);
        assert!(owner_preset_permissions().contains(&Permission::HooksTrust));
        let _off = only_features(&[]);
        assert!(!owner_preset_permissions().contains(&Permission::HooksTrust));
        for preset in PresetName::ALL {
            assert!(!preset.permissions().contains(&Permission::HooksTrust), "{preset}");
        }
        // A workspace-wide grant: a restricted principal never holds it.
        let restricted = Principal {
            scope: owned("deploy"),
            ..owner()
        };
        assert!(!holds(&restricted, Permission::HooksTrust));
    }

    #[test]
    fn is_refused_at_issue_to_a_restricted_scope() {
        local(async {
            let _on = only_features(&["hooks"]);
            let options = IssueOptions {
                principal: "bot".to_owned(),
                permissions: Some(vec![Permission::HooksTrust]),
                scope: Some(owned("x")),
                ..IssueOptions::default()
            };
            let error = CredentialStore::in_memory().unwrap().issue(options).await.unwrap_err();
            let message = error.message();
            assert!(message.contains("cannot be granted to a restricted scope"), "{message}");
        });
    }

    #[test]
    fn issued_with_the_flag_on_stays_out_of_what_a_release_without_it_reads() {
        local(async {
            let place = Place::new();
            let file = place.dir.join("credentials.json");
            let credentials = CredentialStore::open(&file).unwrap();
            let issue = async |principal: &str, preset| {
                let options = IssueOptions {
                    principal: principal.to_owned(),
                    preset: Some(preset),
                    ..IssueOptions::default()
                };
                credentials.issue(options).await.unwrap().credential.id
            };
            let owner = issue("laptop", PresetName::Owner).await;
            let bot = issue("bot", PresetName::Client).await;
            assert!(holds(&credentials.current(&owner).unwrap(), Permission::HooksTrust));

            // This release with the flag off reads the file and the grant it holds.
            let _off = only_features(&[]);
            let flag_off = CredentialStore::open(&file).unwrap().current(&owner).unwrap();
            assert!(flag_off.permissions.contains(&Permission::HooksTrust));

            // A release from before the permission knows every other name, and refuses the file when a
            // record's `permissions` holds one it does not know.
            let raw = parse(&place.dir.read("credentials.json")).unwrap();
            let records = raw["credentials"].as_array().unwrap();
            assert_eq!(raw["version"], json!(1));
            assert_eq!(records[0]["id"], json!(owner));
            assert_eq!(records[1]["id"], json!(bot));
            for record in records {
                for name in record["permissions"].as_array().unwrap() {
                    let known = Permission::ALL.iter().find(|known| known.as_str() == name);
                    assert!(known.is_some_and(|known| *known != Permission::HooksTrust), "{name}");
                }
            }
            assert_eq!(records[0]["hookPermissions"], json!(["hooks.trust"]));
            assert!(!records[1].to_string().contains("hooks"));
        });
    }

    fn owned(workflow: &str) -> ResourceScope {
        ResourceScope {
            workflows: Grant::Only(vec![workflow.to_owned()]),
            runs: RunScope::Owned,
            plans: None,
        }
    }
}

mod the_acts {
    use super::*;

    #[test]
    fn a_credential_without_the_permission_can_neither_trust_nor_revoke_and_the_refusal_is_audited() {
        local(async {
            let trust = Trust::new();
            let config = trust.place.config(json!([notify()]));
            trust.trust(&config).await;
            let others: Vec<Permission> = Permission::ALL
                .iter()
                .copied()
                .filter(|permission| *permission != Permission::HooksTrust)
                .collect();
            let without = credential("laptop", &others);
            let reviewed = trust.review(&config).await;
            let refused = trust_hook_as(&without, reviewed.request(), &trust.acts).await;
            assert_eq!(code_of(&refused.unwrap_err()), "AUTH_FORBIDDEN");
            let refused = revoke_hook_as(&without, "daemon/notify", &trust.acts).await;
            assert_eq!(code_of(&refused.unwrap_err()), "AUTH_FORBIDDEN");
            assert_eq!(trust.trusted_refs().await, ["daemon/notify"]);
            let target = json!({ "ref": "daemon/notify" });
            assert_eq!(
                trust.audited()[1..],
                [
                    json!(["authz.denied", "hooks.trust", "denied", "AUTH_FORBIDDEN", target]),
                    json!(["authz.denied", "hooks.revoke", "denied", "AUTH_FORBIDDEN", target]),
                ]
            );

            let _off = only_features(&[]);
            let refused = trust_hook_as(&owner(), reviewed.request(), &trust.acts).await;
            assert!(refused.unwrap_err().is(ErrorCode::NotSupported));
        });
    }

    #[test]
    fn trust_and_revoke_lines_in_the_audit_file_hold_ids_and_digests_only() {
        local(async {
            let trust = Trust::new();
            let sink = Rc::new(
                FileAuditSink::open(trust.place.dir.join("auth/audit.jsonl"))
                    .await
                    .unwrap(),
            );
            let acts = HookTrustActs {
                audit: sink.clone() as Rc<dyn AuditSink>,
                ..trust.acts.clone()
            };
            let config = trust.place.config(json!([notify()]));
            let reviewed = trust.review(&config).await;
            let record = trust_hook_as(&owner(), reviewed.request(), &acts).await.unwrap();
            assert!(revoke_hook_as(&owner(), "daemon/notify", &acts).await.unwrap());
            sink.flush().await;
            let text = trust.place.dir.read("auth/audit.jsonl");
            let lines: Vec<Json> = text.lines().map(|line| parse(line).unwrap()).collect();
            let line = |operation: &str, target: Json| {
                json!({
                    "at": AT,
                    "event": "operation",
                    "transport": "socket",
                    "actor": { "principal": "laptop", "kind": "credential", "credential": "cred12345678" },
                    "operation": operation,
                    "target": target,
                    "outcome": "succeeded",
                })
            };
            let trusted = json!({
                "ref": "daemon/notify",
                "trustHash": record.trust_hash,
                "programDigest": record.program_digest.unwrap(),
            });
            assert_eq!(
                lines,
                [
                    line("hooks.trust", trusted),
                    line("hooks.revoke", json!({ "ref": "daemon/notify" })),
                ]
            );
            for value in [
                &*trust.place.config_dir(),
                "notify.sh",
                "/bin/sh",
                "secret-arg-canary",
                "literal-env-canary",
                "TOKEN_CANARY",
            ] {
                assert!(!text.contains(value), "{value}");
            }
        });
    }

    #[test]
    fn a_trust_request_naming_the_digests_of_an_earlier_review_is_refused() {
        local(async {
            let trust = Trust::new();
            let config = trust.place.config(json!([notify()]));
            let reviewed = trust.review(&config).await;
            trust
                .place
                .program("notify.sh", "#!/bin/sh\necho changed after review\n");
            let refused = trust_hook_as(&owner(), reviewed.request(), &trust.acts).await;
            assert!(refused.unwrap_err().is(ErrorCode::RevisionStale));
            assert_eq!(trust.trusted_refs().await, [""; 0]);
            assert_eq!(
                trust.audited(),
                [json!(["operation", "hooks.trust", "failed", "REVISION_STALE", { "ref": "daemon/notify" }])]
            );
            assert!(trust.untrusted(&config).await.is_some());
        });
    }

    /// A hook that calls the MCP server `pager`, reviewed by the owner.
    async fn page(trust: &Trust) -> Reviewed {
        let definition = json!({
            "id": "page",
            "event": "run.finished",
            "mcp": { "server": "pager", "tool": "page" },
        });
        let origin = HookOrigin::Daemon;
        let hook = DeclaredHook {
            source_id: hook_source_id(&origin),
            r#ref: hook_ref(&origin, "page"),
            definition: HookDefinition::parse(&definition).unwrap(),
            origin,
        };
        trust.review_of(hook, &trust.place.config(json!([]))).await
    }

    #[test]
    fn an_mcp_hook_is_not_trusted_for_a_principal_that_is_not_granted_its_server() {
        local(async {
            let cases = [
                // Without `capabilities.use`.
                Principal {
                    capabilities: Some(Grant::All),
                    ..owner()
                },
                // With a grant that does not name the server.
                Principal {
                    capabilities: Some(Grant::Only(Vec::new())),
                    ..credential("laptop", &[Permission::HooksTrust, Permission::CapabilitiesUse])
                },
            ];
            for who in cases {
                let trust = Trust::new();
                let reviewed = page(&trust).await;
                let refused = trust_hook_as(&who, reviewed.request(), &trust.acts).await;
                assert_eq!(code_of(&refused.unwrap_err()), "AUTH_FORBIDDEN");
                let target = json!({ "ref": "daemon/page", "mcpServers": "pager" });
                assert_eq!(
                    trust.audited(),
                    [json!([
                        "authz.denied",
                        "hooks.trust",
                        "denied",
                        "AUTH_FORBIDDEN",
                        target
                    ])]
                );
                assert_eq!(trust.trusted_refs().await, [""; 0]);
            }
        });
    }

    #[test]
    fn an_mcp_hook_is_trusted_for_a_principal_whose_grant_names_its_server() {
        local(async {
            let trust = Trust::new();
            let reviewed = page(&trust).await;
            let every_server = CapabilityGrantEntry::Any(AnyCapability {
                kind: CapabilityKind::McpServer,
                any: True,
            });
            let who = Principal {
                capabilities: Some(Grant::Only(vec![every_server])),
                ..credential("alice", &[Permission::HooksTrust, Permission::CapabilitiesUse])
            };
            let record = trust_hook_as(&who, reviewed.request(), &trust.acts).await.unwrap();
            assert_eq!((&*record.r#ref, &*record.by), ("daemon/page", "alice"));
            assert_eq!(trust.trusted_refs().await, ["daemon/page"]);
        });
    }
}

mod applying_a_configuration {
    use super::*;

    /// A generation store that remembers, and an admission that starts nothing.
    #[derive(Default)]
    struct Generations(RefCell<HashMap<String, Json>>);

    #[async_trait(?Send)]
    impl GenerationStore for Generations {
        async fn get_generation(&self, id: &str) -> Result<Option<Json>> {
            Ok(self.0.borrow().get(id).cloned())
        }

        async fn put_generation(&self, id: &str, snapshot: Json) -> Result<()> {
            self.0.borrow_mut().insert(id.to_owned(), snapshot);
            Ok(())
        }
    }

    #[async_trait(?Send)]
    impl GenerationAdmission for Generations {
        async fn validate_start_run(&self, _: StartRunOptions, _: Rc<GenerationMaterial>) -> Result<LaunchCheck> {
            Ok(LaunchCheck::default())
        }

        async fn start_run(&self, _: StartRunOptions, _: Rc<GenerationMaterial>) -> Result<String> {
            Ok("unused".to_owned())
        }
    }

    /// The daemon's configuration: the file and the generation that is active.
    struct Configuration {
        model: Rc<ConfigModel>,
        generations: Rc<ConfigurationGenerations>,
    }

    async fn configuration(place: &Place) -> Configuration {
        let assets = GenerationAssets {
            workspace_inputs: Some(WorkspaceInputs {
                config_dir: place.config_dir(),
                kepler_task_dir: None,
            }),
            ..GenerationAssets::default()
        };
        let reloaded = assets.clone();
        let generations = Rc::new(Generations::default());
        let options = GenerationOptions {
            store: generations.clone(),
            workflows: Rc::new(InMemoryWorkflowVersionStore::default()),
            load_assets: Rc::new(move |_| {
                let assets = reloaded.clone();
                Box::pin(async move { Ok(assets) })
            }),
            admission: generations,
            validate_custom_node: None,
            node_types: None,
            restore_plugin_executors: None,
        };
        // The same workspace and version as each save: only `hooks` changes, which is reloadable.
        let config = place.config(json!([]));
        let generations = ConfigurationGenerations::boot(options, &config, "", Some(assets)).await;
        let generations = Rc::new(generations.unwrap());
        let model = ConfigModel::new(ConfigModelOptions {
            config_dir: place.config_dir(),
            generations: Some(Rc::new(ActiveGenerations(generations.clone()))),
            ..ConfigModelOptions::default()
        });
        Configuration { model, generations }
    }

    async fn save_and_apply(configuration: &Configuration, place: &Place, extra: &str) {
        let Configuration { model, generations } = configuration;
        let root = Json::String(place.path("workspace"));
        let text = format!(
            "version: 3
experimental: {{ hooks: true }}
workspace: {{ provider: local, root: {root} }}
hooks:
  list:
    - id: notify
      event: run.finished
      command: {{ program: \"${{ORRERY_HOOKS_DIR}}/notify.sh\", interpreter: /bin/sh{extra} }}
"
        );
        let read = model.read(ConfigDocument::Config).await.unwrap();
        let save = ConfigSetParams {
            text: Some(text),
            ..ConfigSetParams::new(ConfigDocument::Config, read.revision)
        };
        let saved = model.set(save, None, None).await.unwrap();
        let active = generations.current().snapshot.id.clone();
        let apply = ConfigApplyParams::new(saved.document.revision, active);
        let applied = model.apply(apply, None).await.unwrap();
        assert_eq!(applied.outcome, ConfigApplyResultOutcome::Applied);
    }

    #[test]
    fn leaves_a_new_hook_pending_and_ends_the_trust_of_a_changed_one() {
        local(async {
            let trust = Trust::new();
            let configuration = configuration(&trust.place).await;
            let attention = HookTrustAttention::new(HookTrustAttentionOptions {
                store: trust.acts.store.clone(),
                config_dir: trust.place.config_dir(),
                logger: None,
            });
            // Added by an apply: pending, not trusted, nothing written or audited.
            save_and_apply(&configuration, &trust.place, "").await;
            let mut hook = notify();
            hook["command"].as_object_mut().unwrap().shift_remove("args");
            hook.as_object_mut().unwrap().shift_remove("env");
            let added = trust.place.config(json!([hook]));
            assert_eq!(trust.untrusted(&added).await, Some(HookUntrustedReason::Untrusted));
            assert_eq!(trust.trusted_refs().await, [""; 0]);
            assert_eq!(trust.audited(), [Json::Null; 0]);
            let items = attention.review(&added, &WorkflowRegistry::default()).await.unwrap();
            assert_eq!(items, [item(HookUntrustedReason::Untrusted)]);

            // The owner trusts what they reviewed. Then the program and the definition change, and the
            // change is applied: the old trust record is all there is, and the check refuses both.
            let trusted = trust.trust(&added).await;
            trust
                .place
                .program("notify.sh", "#!/bin/sh\necho changed after review\n");
            save_and_apply(&configuration, &trust.place, ", args: [--changed]").await;
            assert_eq!(trust.acts.store.records().await.unwrap(), [trusted]);
            let audited = trust.audited();
            assert_eq!(audited.len(), 1);
            assert_eq!(
                (&audited[0][1], &audited[0][2]),
                (&json!("hooks.trust"), &json!("succeeded"))
            );
            assert_eq!(trust.untrusted(&added).await, Some(HookUntrustedReason::ProgramChanged));
            hook["command"]["args"] = json!(["--changed"]);
            let changed = trust.place.config(json!([hook]));
            assert_eq!(
                trust.untrusted(&changed).await,
                Some(HookUntrustedReason::DefinitionChanged)
            );
        });
    }
}

fn item(reason: HookUntrustedReason) -> HookTrustAttentionItem {
    HookTrustAttentionItem {
        r#ref: "daemon/notify".to_owned(),
        reason,
    }
}

#[test]
fn attention_rehashes_originals_on_each_load_and_logs_an_edited_program_once() {
    local(async {
        let trust = Trust::new();
        let lines = Lines::new();
        let attention = HookTrustAttention::new(HookTrustAttentionOptions {
            store: trust.acts.store.clone(),
            config_dir: trust.place.config_dir(),
            logger: Some(lines.clone()),
        });
        let audit = json!({
            "id": "audit",
            "event": "run.started",
            "command": { "program": "${ORRERY_HOOKS_DIR}/audit.sh" },
            "enabled": false,
        });
        let config = trust.place.config(json!([notify(), audit]));
        let workflows = WorkflowRegistry::default();
        let review = async || attention.review(&config, &workflows).await.unwrap();
        assert_eq!(review().await, [item(HookUntrustedReason::Untrusted)]);
        trust.trust(&config).await;
        assert_eq!(review().await, []);
        trust.place.program("notify.sh", "#!/bin/sh\necho edited by an agent\n");
        let edited = [item(HookUntrustedReason::ProgramChanged)];
        assert_eq!(review().await, edited);
        review().await;
        assert_eq!(attention.items(), edited);
        let warned = |reason: &str| {
            format!(
                "hook daemon/notify is not trusted ({reason}); it will not run until the owner trusts it with orrery hooks trust daemon/notify"
            )
        };
        assert_eq!(
            lines.at(LogLevel::Warn),
            [warned("untrusted"), warned("program-changed")]
        );
        assert_includes(
            &Json::Object(lines.all()[0].fields.clone()),
            json!({ "hook": "daemon/notify", "reason": "untrusted" }),
        );
    });
}

#[test]
fn the_last_review_has_the_last_word_however_long_an_older_one_reads() {
    local(async {
        let trust = Trust::new();
        let attention = HookTrustAttention::new(HookTrustAttentionOptions {
            store: trust.acts.store.clone(),
            config_dir: trust.place.config_dir(),
            logger: None,
        });
        let many = (0..40).map(|n| {
            let mut other = notify();
            other["id"] = json!(format!("other-{n}"));
            other
        });
        let long = trust.place.config(iter::once(notify()).chain(many).collect());
        let config = trust.place.config(json!([notify()]));
        let workflows = WorkflowRegistry::default();
        trust.trust(&config).await;
        let (older, last) = tokio::join!(
            attention.review(&long, &workflows),
            attention.review(&config, &workflows)
        );
        assert_eq!((older.unwrap().len(), last.unwrap()), (40, vec![]));
        assert_eq!(attention.items(), []);
    });
}
