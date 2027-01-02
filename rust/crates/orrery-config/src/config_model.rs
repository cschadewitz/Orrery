//! The configuration model: `config.get`, `config.set` and the `config.changed` push, over
//! the workspace's two configuration documents (#174, #266).
//!
//! **Two documents, one method.** `orrery.config.yaml` is hand-written and full of comments;
//! `orrery.permissions.json` is the ADR 0009 sidecar, machine-written, and the only place a
//! standing grant lives. A screen that showed one without the other could not show the
//! effective permission policy at all, so `config.get` returns both and `config.set` names
//! which one it writes.
//!
//! **A YAML write never re-serialises the parsed config.** `stringify(OrreryConfigSchema.parse(x))`
//! would be one line of code and would destroy the file: every default in the schema would
//! materialise into the text, and every comment in it would vanish. So a `patch` edits the
//! YAML [`Document`] - the comment-preserving representation - with `set_in` and
//! `delete_in`, and a `text` write stores the bytes the client sent, verbatim. Either way the
//! resulting text is parsed and schema-checked *before* it replaces the file, so a refusal
//! leaves the old file exactly as it was.
//!
//! **The sidecar is the exception, deliberately.** Both of its modes go through
//! `replace_permission_policy_file` in orrery-guards, which takes the `link()` lock and writes
//! the fixed key order a machine write uses. That means a `text` write of the sidecar is
//! *canonicalised* rather than stored verbatim - reformatting is lost, though nothing else
//! is. It is the right trade for that file: it is generated, its whole reason for being JSON
//! with a fixed key order is that a rewrite should be a minimal diff (ADR 0009), and a second
//! writer that did not take the lock would lose exactly the race #266 asks to be tested - a
//! run answering "always" at the moment an operator saves an edit.
//!
//! **`revision` is a content hash, and it is compared under the write lock.** A client sends
//! back the revision it read; anything else is `CONFIG_STALE`, with both revisions, rather
//! than a write that wins by arriving second. There is no lease here: a configuration file is
//! not a run, and #160's lease story is about who may interpret a run, not who may edit a
//! file. What there is, is a lock per document, and the compare lives *inside* it - the YAML
//! under `<configFile>.lock` (`with_file_lock`), the sidecar inside
//! `replace_permission_policy_file`'s `link()` lock, which is where `expected_revision` is now
//! re-hashed. Compare-then-write as two steps had a window in it, and the thing that fitted
//! through the window was the sidecar case this file is about: a run answering "always"
//! between an operator's `config.get` and their `config.set`, whose grant the replace then
//! dropped without anybody being told.

use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{
    Clock, ErrorCode, Json, JsonObject, Listeners, OrreryError, Result, Subscription, Work, finish, iso_from_ms, json,
    node_path,
};
use orrery_core::util::hash::sha256;
use orrery_core::workflow::ValidationContext;
use orrery_guards::permission_file::{put_in_place, write_beside};
use orrery_guards::permissions::{
    ReplacePolicyOptions, SaveJudgedRuleOptions, SaveJudgedRuleOutcome, SidecarLock, permission_overlay_for,
    permission_policy_path, replace_permission_policy_file, save_judged_rule,
};
use orrery_js::json as js;
use orrery_js::string::to_utf8;
use orrery_model::permission::{
    ConfiguredPermissionPolicy, effective_permission_policy, is_wildcard_permission_rule, permission_rule_expired,
};
use orrery_model::{
    OrreryConfig, PERMISSION_POLICY_FILE_SCHEMA, PermissionPolicyFile, SidecarPermissionRule,
    SidecarPermissionRuleGrantedFor,
};
use orrery_protocol::{
    ConfigApplyParams, ConfigApplyResult, ConfigChangedParamsKind, ConfigDocument, ConfigDocumentView,
    ConfigEffectivePolicy, ConfigGenerationStatus, ConfigGetResult, ConfigSetParams, ConfigSetResult,
    ConfigSetResultValidation, ConfigValidationError, EffectiveAgentPolicy, EffectiveJudgedRule,
    EffectiveJudgedRuleSource, EffectivePermissionRule, EffectiveRuleSource, PermissionsSaveJudgedRuleParams,
    PermissionsSaveJudgedRuleResult, PermissionsSaveJudgedRuleResultOutcome,
};
use orrery_protocol::{ProtocolFault, ProtocolOnlyErrorCode};
use orrery_sys::file_lock::{CONFIG_FILE_LOCK, HeldLock, with_file_lock};
use orrery_sys::fs;
use orrery_yaml::{Document, Key, Node, ParseOptions};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::config_capabilities::effective_capabilities;
use crate::config_collection_edits::{UNSAFE_KEYS, lower_config_edits};
use crate::config_form_schema::describe_config_form_schema;
use crate::config_references::config_reference_errors;
use crate::config_schema::describe_config_schema;
use crate::schemas::{parse_config, parse_writable_permissions};
use crate::template_authoring::{TemplateAuthoringOptions, TemplateAuthoringService};
use crate::workflow_drafts::{WorkflowDraftOptions, WorkflowDraftService};
use crate::{Check, ConfigHost, checked};

/// The default name a `config.set` creates when the workspace has no config file yet.
pub const DEFAULT_CONFIG_FILENAME: &str = "orrery.config.yaml";

pub type ConfigChangeKind = ConfigChangedParamsKind;

/// A workflow of an activated generation, as `workflows.changed` tells of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangedWorkflow {
    pub id: String,
    pub version: String,
    pub removed: Option<bool>,
}

/// Structural seam: the engine provider is injected at bootstrap, never fabricated here.
#[async_trait(?Send)]
pub trait ConfigGenerationProvider {
    fn effective_config(&self) -> Json;

    /// `raw` is `None` when the saved text is not YAML.
    fn status(&self, raw: Option<&Json>, revision: &str) -> Result<ConfigGenerationStatus>;

    /// `recheck` fails when the saved file or the caller's authority changed meanwhile.
    async fn apply(
        &self,
        raw: Option<Json>,
        revision: &str,
        expected_generation: &str,
        validate_only: bool,
        recheck: Check,
    ) -> Result<ConfigApplyResult>;

    fn on_change(&self, listener: Box<dyn Fn(&ConfigGenerationStatus, &[ChangedWorkflow])>) -> Subscription;

    /// Why a daemon could not start with this candidate, when it waits for a restart (#2603).
    async fn restart_problem(&self, _raw: &Json) -> Result<Option<ConfigValidationError>> {
        Ok(None)
    }

    /// The active generation's references, for validating a workflow draft (#180).
    fn validation_context(&self) -> Option<ValidationContext<'static>> {
        None
    }

    /// The `custom:*` node types the active generation has an executor for (#1376).
    fn custom_node_types(&self) -> Option<Vec<String>> {
        None
    }
}

#[derive(Clone, Default)]
pub struct ConfigModelOptions {
    /// The directory the two documents live in - `OrreryApp.config_dir`.
    pub config_dir: String,
    pub generations: Option<Rc<dyn ConfigGenerationProvider>>,
    /// The config file discovery actually found, when it found one. Absent means the workspace
    /// is running on schema defaults; `config.get` reports `exists: false` at the path a
    /// `config.set` would create, which is `<configDir>/orrery.config.yaml`.
    pub config_file: Option<String>,
    /// The sidecar. Defaults to `orrery.permissions.json` in `config_dir`, or the one from before the
    /// rename when that is the only one there (`permission_policy_path` says why).
    pub permissions_file: Option<String>,
    /// Injectable so a test can pin `asOf` and the notification's `at`.
    pub clock: Option<Rc<dyn Clock>>,
}

/// What a `config.changed` frame carries, before a subscription stamps its own id on it.
#[derive(Clone, Debug, PartialEq)]
pub struct ConfigChange {
    pub document: ConfigDocument,
    pub revision: String,
    pub path: String,
    pub at: String,
    pub kind: Option<ConfigChangeKind>,
    pub generation: Option<ConfigGenerationStatus>,
    pub workflows: Option<Vec<ChangedWorkflow>>,
}

/// The two configuration documents, read and written.
///
/// It is a `config.changed` source as well as a method implementation: the subscriptions
/// attach to `on_change` exactly as they attach to the agent health tracker, because the
/// frame has the same shape of life - no run, no cursor, nothing to replay.
pub struct ConfigModel {
    pub templates: Rc<TemplateAuthoringService>,
    /// Workflow drafts (#180): edited beside the workflow, published through the same lock and apply.
    pub workflow_drafts: Rc<WorkflowDraftService>,
    documents: Rc<Documents>,
    _activations: Subscription,
}

struct Documents {
    generations: Option<Rc<dyn ConfigGenerationProvider>>,
    config_file: String,
    permissions_file: String,
    clock: Rc<dyn Clock>,
    listeners: Listeners<ConfigChange>,
}

impl ConfigModel {
    pub fn new(opts: ConfigModelOptions) -> Rc<Self> {
        let documents = Rc::new(Documents {
            config_file: opts
                .config_file
                .unwrap_or_else(|| node_path::join(&[&opts.config_dir, DEFAULT_CONFIG_FILENAME])),
            permissions_file: opts
                .permissions_file
                .unwrap_or_else(|| permission_policy_path(&opts.config_dir)),
            clock: opts.clock.unwrap_or_else(orrery_base::system_clock),
            generations: opts.generations,
            listeners: Listeners::new(),
        });
        let activations = match &documents.generations {
            None => Subscription::none(),
            Some(generations) => {
                let model = Rc::downgrade(&documents);
                generations.on_change(Box::new(move |generation, workflows| {
                    let Some(model) = model.upgrade() else { return };
                    model.listeners.emit(&ConfigChange {
                        document: ConfigDocument::Config,
                        path: model.config_file.clone(),
                        revision: generation.active_revision.clone(),
                        at: model.clock.iso_now(),
                        kind: Some(ConfigChangeKind::Activated),
                        generation: Some(generation.clone()),
                        workflows: Some(workflows.to_vec()),
                    });
                }))
            }
        };
        Rc::new(ConfigModel {
            templates: Rc::new(TemplateAuthoringService::new(TemplateAuthoringOptions {
                base_dir: opts.config_dir.clone(),
                host: documents.clone(),
            })),
            workflow_drafts: Rc::new(WorkflowDraftService::new(WorkflowDraftOptions {
                base_dir: opts.config_dir,
                host: documents.clone(),
                clock: documents.clock.clone(),
            })),
            documents,
            _activations: activations,
        })
    }

    /// Run `command` as the only writer of the workspace's configuration: these documents, templates,
    /// workflows, suites.
    pub async fn exclusive<T>(&self, command: impl AsyncFnOnce() -> Result<T>) -> Result<T> {
        self.documents.locked(async |_| command().await).await
    }

    /// Where each document is. Public so `orrery serve` can say what it is serving.
    pub fn path_of(&self, document: ConfigDocument) -> &str {
        self.documents.path_of(document)
    }

    /// Subscribe to writes of either document.
    pub fn on_change(&self, listener: impl Fn(&ConfigChange) + 'static) -> Subscription {
        self.documents.listeners.subscribe(listener)
    }

    /// Announce a document somebody else wrote. `inputs.answer` with `always` appends to the
    /// sidecar through `record_always_decision`, which knows nothing about subscriptions, so the
    /// control model calls this afterwards - a config screen has to see Orrery's own writes, not
    /// only the operator's (ADR 0009: the sidecar is meant to be read).
    pub async fn announce(&self, document: ConfigDocument) -> Result<()> {
        self.documents.announce(document).await
    }

    /// Allowlisted operator projection: never constructs the raw config editor response.
    pub async fn operator_status(&self) -> Result<ConfigGenerationStatus> {
        let Some(generations) = &self.documents.generations else {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "configuration generations are unavailable",
            ));
        };
        let config = self.documents.read(ConfigDocument::Config).await?;
        generations.status(configuration_value(&config).as_ref(), &config.revision)
    }

    /// `config.get`: both documents, the schema a form renders, and the effective permission
    /// policy the two of them add up to.
    ///
    /// Editor bytes are unredacted and require config.read authority. The generation provider
    /// reports saved versus active state; the effective policy uses active config plus the
    /// current sidecar. A saved draft must never masquerade as the running permission policy.
    ///
    /// `flat_schema` is true unless the client asks to skip the flat schema.
    pub async fn get(&self, authorize: Option<Check>, flat_schema: bool) -> Result<ConfigGetResult> {
        let mut view = self.documents.get(authorize.as_ref(), flat_schema).await?;
        view.config = on_the_wire(view.config);
        Ok(view)
    }

    /// `config.set`: write one document, or say why it cannot be written.
    ///
    /// Saving changes only the document. Explicit apply validates and activates a generation
    /// for future launches; existing runs retain their admitted choices. Sidecar edits remain
    /// live at the next permission check. No save takes a run lease or appends a run event.
    ///
    /// **`CONFIG_STALE` is decided inside the write lock, not before it.** The revision compare
    /// and the write used to be two unsynchronised steps, with a window between them wide enough
    /// for the case ADR 0009 is about: a run answering "always" appends a grant to the sidecar
    /// between an operator's `config.get` and their `config.set`, the compare sees the revision
    /// it read, and the replace drops the grant. So each document now re-reads and re-hashes
    /// under the lock its writer takes - `<configFile>.lock` via `with_file_lock` for the YAML,
    /// and the sidecar's own `link()` lock inside `replace_permission_policy_file`. The compare
    /// before the lock stays, because it refuses the ordinary case sooner; it is no longer the
    /// one that decides.
    ///
    /// `authorize_judged` is the authority a change to judged (plain-language) rules needs as well
    /// (#701 review): the same `permissions.grant` that `permissions.saveJudgedRule` asks for.
    /// Checked whenever the write would change the judged rules on disk, at the start and again
    /// under the lock.
    pub async fn set(
        &self,
        params: ConfigSetParams,
        authorize: Option<Check>,
        authorize_judged: Option<Check>,
    ) -> Result<ConfigSetResult> {
        let documents = self.documents.clone();
        let mut done = finish(async move { documents.set(params, authorize, authorize_judged).await }).await?;
        done.document = on_the_wire(done.document);
        Ok(done)
    }

    /// `permissions.saveJudgedRule` (protocol 2.12, #701): save a plain-language rule a person
    /// wrote or accepted to the sidecar, through its own writer and under its own lock, like
    /// every other sidecar write. The rule must belong to an agent the active configuration
    /// declares: a rule for nobody would be saved and never consulted. The lifetime is stamped
    /// on the daemon's clock, as `inputs.answer`'s is, so the client's clock never decides when
    /// a rule ends. The authority check runs again under the lock and just before the rename.
    pub async fn save_judged_rule(
        &self,
        params: PermissionsSaveJudgedRuleParams,
        authorize: Option<Check>,
    ) -> Result<PermissionsSaveJudgedRuleResult> {
        let documents = self.documents.clone();
        finish(async move { documents.save_judged_rule(params, authorize).await }).await
    }

    pub fn can_apply(&self) -> bool {
        self.documents.generations.is_some()
    }

    /// Explicit manual refresh: reads current file bytes and all candidate assets under the writer lock.
    pub async fn apply(&self, params: ConfigApplyParams, authorize: Option<Check>) -> Result<ConfigApplyResult> {
        let documents = self.documents.clone();
        finish(async move {
            checked(authorize.as_ref()).await?;
            documents
                .locked(async |_| documents.clone().apply_now(&params, authorize.clone()).await)
                .await
        })
        .await
    }

    /// One document as it is on disk. A file that is not there is `exists: false`, not an error.
    pub async fn read(&self, document: ConfigDocument) -> Result<ConfigDocumentView> {
        Ok(on_the_wire(self.documents.read(document).await?))
    }
}

#[async_trait(?Send)]
impl ConfigHost for Documents {
    async fn read_config(&self) -> Result<ConfigGetResult> {
        self.get(None, true).await
    }

    async fn exclusive(&self, command: Work<'_>) -> Result<()> {
        self.locked(async |_| command().await).await
    }

    /// Template publication holds the same lock across catalog verification and generation activation.
    async fn apply_locked(
        self: Rc<Self>,
        params: ConfigApplyParams,
        recheck: Option<Check>,
    ) -> Result<ConfigApplyResult> {
        self.apply_now(&params, recheck).await
    }

    async fn changed(&self) -> Result<()> {
        self.announce(ConfigDocument::Config).await
    }

    fn validation_context(&self) -> Option<ValidationContext<'static>> {
        self.generations.as_ref()?.validation_context()
    }

    fn custom_node_types(&self) -> Option<Vec<String>> {
        self.generations.as_ref()?.custom_node_types()
    }
}

impl Documents {
    fn path_of(&self, document: ConfigDocument) -> &str {
        match document {
            ConfigDocument::Config => &self.config_file,
            ConfigDocument::Permissions => &self.permissions_file,
        }
    }

    async fn announce(&self, document: ConfigDocument) -> Result<()> {
        let view = self.read(document).await?;
        self.publish(&view);
        Ok(())
    }

    /// Runs `command` under `<configFile>.lock`, the lock every writer of the config file takes.
    async fn locked<T>(&self, command: impl AsyncFnOnce(&HeldLock) -> Result<T>) -> Result<T> {
        fs::mkdir_all(node_path::dirname(&self.config_file)).await?;
        with_file_lock(format!("{}.lock", self.config_file), &CONFIG_FILE_LOCK, command).await
    }

    fn status_of(&self, config: &ConfigDocumentView) -> Result<Option<ConfigGenerationStatus>> {
        self.generations
            .as_ref()
            .map(|generations| generations.status(configuration_value(config).as_ref(), &config.revision))
            .transpose()
    }

    async fn get(&self, authorize: Option<&Check>, flat_schema: bool) -> Result<ConfigGetResult> {
        checked(authorize).await?;
        let config = self.read(ConfigDocument::Config).await?;
        let permissions = self.read(ConfigDocument::Permissions).await?;
        checked(authorize).await?;
        let active = match &self.generations {
            Some(generations) => Some(generations.effective_config()),
            None => configuration_value(&config),
        };
        let capabilities = effective_capabilities(active.as_ref())?;
        let effective = match &self.generations {
            Some(generations) => self.effective(Some(&generations.effective_config()), permissions.parsed.as_ref()),
            None => self.effective(config.parsed.as_ref(), permissions.parsed.as_ref()),
        };
        Ok(ConfigGetResult {
            // Only a client older than the form schema reads the flat one (#1367); it never asks to skip it.
            schema: flat_schema.then(describe_config_schema),
            form_schema: Some(describe_config_form_schema()),
            effective,
            capabilities,
            generation: self.status_of(&config)?,
            as_of: self.clock.iso_now(),
            config,
            permissions,
        })
    }

    async fn set(
        self: Rc<Self>,
        params: ConfigSetParams,
        authorize: Option<Check>,
        authorize_judged: Option<Check>,
    ) -> Result<ConfigSetResult> {
        checked(authorize.as_ref()).await?;
        if params.validate_only == Some(true) {
            // Nothing is written, so there is nothing to serialise against: this reports what the
            // document would be, and a `CONFIG_STALE` here is advice rather than a verdict.
            let current = self.read(params.document).await?;
            checked(authorize.as_ref()).await?;
            refuse_if_stale(&params, &current)?;
            let text = next_text(&current, &params)?;
            let errors = self.problems(params.document, &text).await?;
            checked(authorize.as_ref()).await?;
            let parsed = safe_parse(params.document, &text);
            let capabilities = match (params.document, &parsed) {
                (ConfigDocument::Config, Some(parsed)) => effective_capabilities(Some(parsed))?,
                _ => None,
            };
            return Ok(ConfigSetResult {
                document: ConfigDocumentView {
                    exists: true,
                    revision: sha256(&text),
                    text,
                    // A text that does not parse keeps what the file on disk had, as the view it is spread from does.
                    parsed: parsed.or_else(|| on_the_wire(current.clone()).parsed),
                    document: current.document,
                    path: current.path,
                },
                written: false,
                generation: None,
                validation: Some(ConfigSetResultValidation { errors }),
                capabilities,
                as_of: self.clock.iso_now(),
            });
        }

        let written = match params.document {
            ConfigDocument::Config => {
                self.write_config_file(&params, authorize.as_ref(), authorize_judged.as_ref())
                    .await?
            }
            ConfigDocument::Permissions => {
                self.clone()
                    .write_sidecar_file(&params, authorize.clone(), authorize_judged)
                    .await?
            }
        };
        self.publish(&written);
        let config = match params.document {
            ConfigDocument::Config => written.clone(),
            ConfigDocument::Permissions => self.read(ConfigDocument::Config).await?,
        };
        checked(authorize.as_ref()).await?;
        Ok(ConfigSetResult {
            document: written,
            written: true,
            as_of: self.clock.iso_now(),
            generation: self.status_of(&config)?,
            validation: None,
            capabilities: None,
        })
    }

    async fn save_judged_rule(
        &self,
        params: PermissionsSaveJudgedRuleParams,
        authorize: Option<Check>,
    ) -> Result<PermissionsSaveJudgedRuleResult> {
        checked(authorize.as_ref()).await?;
        let config = self.read(ConfigDocument::Config).await?;
        let active = match &self.generations {
            Some(generations) => Some(generations.effective_config()),
            None => configuration_value(&config),
        };
        // `safeParse(undefined)` fails: a text that is no YAML is not a configuration without agents.
        let active = active.as_ref().and_then(|active| parse_config(active).ok());
        let Some(active) = active else {
            return Err(OrreryError::new(
                ErrorCode::ConfigInvalid,
                "the configuration does not parse: fix it before saving a rule",
            ));
        };
        if !active.agents.iter().any(|agent| agent.id == params.agent_id) {
            return Err(OrreryError::new(
                ErrorCode::AgentNotFound,
                format!("no agent '{}' in the active configuration", params.agent_id),
            )
            .with_details(json!({ "agentId": params.agent_id })));
        }
        let at = self.clock.now();
        let saved = save_judged_rule(SaveJudgedRuleOptions {
            file: self.permissions_file.clone(),
            agent_id: params.agent_id,
            r#match: recast(&params.r#match)?,
            criterion: params.criterion,
            expires_at: params.duration_ms.map(|duration| iso_from_ms(at + duration)),
            // One instant stamps `addedAt` and the expiry, so the rule lasts exactly what was chosen.
            now: Some(at),
            authorize,
            lock: SidecarLock::default(),
        })
        .await?;
        if saved.outcome != SaveJudgedRuleOutcome::AlreadyPresent {
            self.announce(ConfigDocument::Permissions).await?;
        }
        Ok(PermissionsSaveJudgedRuleResult {
            agent_id: saved.agent_id,
            rule_id: saved.rule_id,
            outcome: match saved.outcome {
                SaveJudgedRuleOutcome::Added => PermissionsSaveJudgedRuleResultOutcome::Added,
                SaveJudgedRuleOutcome::Extended => PermissionsSaveJudgedRuleResultOutcome::Extended,
                SaveJudgedRuleOutcome::AlreadyPresent => PermissionsSaveJudgedRuleResultOutcome::AlreadyPresent,
            },
            expires_at: saved.rule.expires_at,
            as_of: self.clock.iso_now(),
        })
    }

    async fn apply_now(
        self: Rc<Self>,
        params: &ConfigApplyParams,
        catalog_check: Option<Check>,
    ) -> Result<ConfigApplyResult> {
        checked(catalog_check.as_ref()).await?;
        let Some(generations) = self.generations.clone() else {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "configuration activation is not wired",
            ));
        };
        let current = self.read(ConfigDocument::Config).await?;
        checked(catalog_check.as_ref()).await?;
        if current.revision != params.expected_revision {
            return Err(moved_before_apply());
        }
        let expected = params.expected_revision.clone();
        let recheck: Check = Rc::new(move || {
            let (model, expected, catalog_check) = (self.clone(), expected.clone(), catalog_check.clone());
            Box::pin(async move {
                let latest = model.read(ConfigDocument::Config).await?;
                checked(catalog_check.as_ref()).await?;
                if latest.revision != expected {
                    return Err(moved_before_apply());
                }
                Ok(())
            })
        });
        recheck().await?;
        generations
            .apply(
                configuration_value(&current),
                &current.revision,
                &params.expected_generation,
                params.validate_only.unwrap_or(false),
                recheck,
            )
            .await
    }

    /// `orrery.config.yaml`, under `<configFile>.lock`.
    ///
    /// Everything between the read and the rename happens in here: patching a YAML document is
    /// read-modify-write, and a compare made outside the lock is a compare of bytes that may not be
    /// the ones being replaced.
    /// `validate`, then for a configuration that waits for a restart whether a daemon could start with it
    /// (#2603). A saved one that cannot leaves no daemon to correct it in Settings with.
    async fn problems(&self, document: ConfigDocument, text: &str) -> Result<Vec<ConfigValidationError>> {
        let errors = validate(document, text);
        let generations = self.generations.as_ref();
        let (ConfigDocument::Config, true, Some(generations)) = (document, errors.is_empty(), generations) else {
            return Ok(errors);
        };
        let raw = parse_document(document, text)?;
        let problem = generations.restart_problem(or_empty(Some(&raw))).await?;
        Ok(problem.into_iter().collect())
    }

    async fn write_config_file(
        &self,
        params: &ConfigSetParams,
        authorize: Option<&Check>,
        authorize_judged: Option<&Check>,
    ) -> Result<ConfigDocumentView> {
        let path = self.path_of(ConfigDocument::Config);
        self.locked(async |lock| {
            checked(authorize).await?;
            let current = self.read(ConfigDocument::Config).await?;
            checked(authorize).await?;
            refuse_if_stale(params, &current)?;
            let text = next_config_text(&current, params)?;
            let errors = self.problems(ConfigDocument::Config, &text).await?;
            if let Some(first) = errors.first() {
                return Err(invalid(path, first, &errors));
            }
            // The commit fence (#701 review), run now and again just before the rename: this writer
            // still holds the lock, the file is still the bytes this edit was made against, and the
            // authority is decided by what those bytes and the new ones say about judged rules. A
            // writer that lost its lock, or a file that moved, fails closed rather than overwriting.
            let commit = async || {
                lock.still_held().await?;
                let on_disk = self.read(ConfigDocument::Config).await?;
                if on_disk.revision != current.revision {
                    return Err(stale(
                        format!("{path} has changed since you read it: write again against the current revision"),
                        json!({
                            "document": "config",
                            "expectedRevision": current.revision,
                            "actualRevision": on_disk.revision,
                        }),
                    ));
                }
                let needed = if changes_judged_rules(ConfigDocument::Config, &on_disk, &text) {
                    authorize_judged.or(authorize)
                } else {
                    authorize
                };
                checked(needed).await
            };
            commit().await?;
            write_atomically(path, &text, commit).await?;
            self.read(ConfigDocument::Config).await
        })
        .await
    }

    /// `orrery.permissions.json`, through the sidecar's own writer and under the sidecar's own
    /// lock - a `link()` lock is only a lock if every writer takes it, and `record_always_decision`
    /// takes that one. `expected_revision` travels with the document so that the compare happens
    /// in there, beside the write, rather than out here where a grant can land between the two.
    async fn write_sidecar_file(
        self: Rc<Self>,
        params: &ConfigSetParams,
        authorize: Option<Check>,
        authorize_judged: Option<Check>,
    ) -> Result<ConfigDocumentView> {
        let current = self.read(ConfigDocument::Permissions).await?;
        checked(authorize.as_ref()).await?;
        refuse_if_stale(params, &current)?;
        let text = next_sidecar_text(&current, params)?;
        let errors = validate(ConfigDocument::Permissions, &text);
        if let Some(first) = errors.first() {
            return Err(invalid(&current.path, first, &errors));
        }
        let judged = authorize_judged.or_else(|| authorize.clone());
        // Refused early when the edit as read changes judged rules; decided again under the lock.
        if changes_judged_rules(ConfigDocument::Permissions, &current, &text) {
            checked(judged.as_ref()).await?;
        }
        let document = js::parse(&text).map_err(OrreryError::foreign)?;
        // Under the sidecar's lock, the writer calls this before the compare and again before the
        // rename: the file read here is the one being replaced, whatever revision the edit quoted.
        let commit = authorize.map(|authorize| -> Check {
            let (model, text) = (self.clone(), Rc::<str>::from(text));
            Rc::new(move || {
                let (model, text) = (model.clone(), text.clone());
                let (authorize, judged) = (authorize.clone(), judged.clone());
                Box::pin(async move {
                    let on_disk = model.read(ConfigDocument::Permissions).await?;
                    if changes_judged_rules(ConfigDocument::Permissions, &on_disk, &text) {
                        checked(judged.as_ref()).await
                    } else {
                        authorize().await
                    }
                })
            })
        });
        let options = ReplacePolicyOptions {
            expected_revision: Some(params.expected_revision.clone()),
            authorize: commit,
            lock: SidecarLock::default(),
        };
        if let Err(error) = replace_permission_policy_file(&current.path, &document, options).await {
            // The writer's stable code, in the wire's words. `details` already carries both hashes.
            if error.is(ErrorCode::ConfigStale) {
                let mut details = JsonObject::new();
                details.insert("document".to_owned(), json!("permissions"));
                details.extend(error.details().cloned().unwrap_or_default());
                return Err(stale(error.message().to_owned(), Json::Object(details)));
            }
            return Err(error);
        }
        self.read(ConfigDocument::Permissions).await
    }

    async fn read(&self, document: ConfigDocument) -> Result<ConfigDocumentView> {
        let path = self.path_of(document).to_owned();
        let text = match fs::read_text(&path).await {
            Ok(text) => text,
            Err(error) if error.is("ENOENT") => {
                return Ok(ConfigDocumentView {
                    document,
                    path,
                    exists: false,
                    revision: String::new(),
                    text: String::new(),
                    parsed: None,
                });
            }
            Err(error) => return Err(error.into()),
        };
        Ok(ConfigDocumentView {
            document,
            path,
            exists: true,
            revision: sha256(&text),
            parsed: safe_parse(document, &text),
            text,
        })
    }

    fn publish(&self, view: &ConfigDocumentView) {
        self.listeners.emit(&ConfigChange {
            document: view.document,
            revision: view.revision.clone(),
            path: view.path.clone(),
            kind: self.generations.as_ref().map(|_| ConfigChangeKind::Saved),
            at: self.clock.iso_now(),
            generation: None,
            workflows: None,
        });
    }

    /// The permission policy each configured agent is actually evaluated under, in evaluation
    /// order, with each rule labelled by the document it came from.
    ///
    /// The order is `effective_permission_policy`'s and nothing else's - configured rules first,
    /// then the sidecar's, then `DEFAULT_PERMISSION_POLICY`'s *when they apply*, first match wins
    /// (ADR 0009 as corrected by #140). It is computed there rather than here, and here rather
    /// than in the app, for the same reason each time: a second implementation of the layering is
    /// a second answer to "why was this allowed", and the two drift.
    ///
    /// The third layer is the reason `source` has a `default` case. Until #140 the defaults were
    /// folded into the parsed config, so `configured` counted them and every one of them was
    /// reported as something the operator had written into `orrery.config.yaml`. An agent whose
    /// config sets `default:` has no third layer at all, and `sidecar_end` is then the end of the
    /// list - which is why this counts rather than assuming. What it counts is the sidecar rules
    /// that are evaluated: a wildcard `allow` is ignored by `permission_overlay_for` (C4-01), so
    /// it is left out here too, or every later rule would be paired with the wrong provenance.
    /// A rule whose `expiresAt` has passed is left out for the same reason, and because it is no
    /// longer part of what is evaluated (#702).
    fn effective(&self, config: Option<&Json>, permissions: Option<&Json>) -> ConfigEffectivePolicy {
        let mut agents = IndexMap::new();
        let Ok(parsed) = parse_config(or_empty(config)) else {
            return ConfigEffectivePolicy { agents };
        };
        let doc = parse_writable_permissions(or_empty(permissions)).unwrap_or(PermissionPolicyFile {
            version: 1,
            agents: IndexMap::new(),
        });
        // One instant for both lists, so an expiring rule cannot be in one and not the other (#702).
        let now = self.clock.now();
        for agent in &parsed.agents {
            agents.insert(
                agent.id.clone(),
                effective_for(&agent.permissions, &doc, &agent.id, now),
            );
        }
        ConfigEffectivePolicy { agents }
    }
}

fn effective_for(
    configured: &ConfiguredPermissionPolicy,
    doc: &PermissionPolicyFile,
    agent_id: &str,
    now: i64,
) -> EffectiveAgentPolicy {
    let saved: &[SidecarPermissionRule] = doc.agents.get(agent_id).map_or(&[], |agent| &agent.rules);
    // Saved judged rules are not typed rules either (#701): the overlay leaves them out.
    let recorded: Vec<&SidecarPermissionRuleGrantedFor> = saved
        .iter()
        .filter_map(|rule| match rule {
            SidecarPermissionRule::GrantedFor(rule) => Some(rule),
            SidecarPermissionRule::SidecarJudgedPermissionRule(_) => None,
        })
        .filter(|&rule| {
            !is_wildcard_permission_rule(&rule.into()) && !permission_rule_expired(rule.expires_at.as_deref(), now)
        })
        .collect();
    let overlay = permission_overlay_for(doc, agent_id, None, now);
    let layered = effective_permission_policy(configured, &[&overlay]);
    // Judged rules are not in `layered.rules` (#702), so only typed ones are counted here.
    let written = configured.rules.iter().filter(|rule| rule.judged().is_none()).count();
    let sidecar_end = written + recorded.len();
    let given = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
    let rules = layered
        .rules
        .iter()
        .enumerate()
        .map(|(index, rule)| {
            let provenance = (written..sidecar_end)
                .contains(&index)
                .then(|| recorded[index - written]);
            EffectivePermissionRule {
                r#match: rule.r#match.clone(),
                decision: rule.decision,
                source: if index < written {
                    EffectiveRuleSource::Config
                } else if index >= sidecar_end {
                    EffectiveRuleSource::Default
                } else {
                    EffectiveRuleSource::Permissions
                },
                added_at: provenance.and_then(|rule| given(&rule.added_at)),
                granted_for: provenance.and_then(|rule| given(&rule.granted_for)),
                expires_at: provenance.and_then(|rule| given(&rule.expires_at)),
            }
        })
        .collect();
    // The plain-language rules (#701), apart from the typed ones and named as the judged
    // lane names them: `config:N` and `sidecar:N` by their index as written, typed rules
    // counted. A saved one whose lifetime has run out is left out, as the lane leaves it out.
    let mut judged = Vec::new();
    for (index, rule) in configured.rules.iter().enumerate() {
        let Some(rule) = rule.judged() else { continue };
        judged.push(EffectiveJudgedRule {
            rule_id: format!("config:{index}"),
            source: EffectiveJudgedRuleSource::Config,
            r#match: rule.r#match.clone(),
            criterion: rule.judge.criterion.clone(),
            mcp: rule.mcp.as_ref().map(wire),
            network: rule.network.as_ref().map(wire),
            advice: rule.advice.as_ref().map(wire),
            added_at: None,
            expires_at: None,
        });
    }
    for (index, rule) in saved.iter().enumerate() {
        let Some(rule) = rule.judged() else { continue };
        if permission_rule_expired(rule.expires_at.as_deref(), now) {
            continue;
        }
        judged.push(EffectiveJudgedRule {
            rule_id: format!("sidecar:{index}"),
            source: EffectiveJudgedRuleSource::Permissions,
            r#match: rule.r#match.clone(),
            criterion: rule.judge.criterion.clone(),
            mcp: None,
            network: None,
            advice: None,
            added_at: given(&rule.added_at),
            expires_at: given(&rule.expires_at),
        });
    }
    EffectiveAgentPolicy {
        default: layered.default,
        rules,
        judged: (!judged.is_empty()).then_some(judged),
    }
}

// ------------------------------------------------------------------ pieces

/// The bytes `params` asks for, whichever document it names.
fn next_text(current: &ConfigDocumentView, params: &ConfigSetParams) -> Result<String> {
    match params.document {
        ConfigDocument::Config => next_config_text(current, params),
        ConfigDocument::Permissions => next_sidecar_text(current, params),
    }
}

/// The new bytes of `orrery.config.yaml`.
///
/// `text` is stored as sent. `patch` edits the parsed `Document`, which is the whole reason
/// it is used here rather than `parse`/`stringify`: `set_in` rewrites one
/// node and leaves every comment, every blank line and every quoting choice in the file
/// alone. A workspace with no config file yet has no comments to preserve, so a patch there
/// starts from an empty mapping and is stringified normally.
fn next_config_text(current: &ConfigDocumentView, params: &ConfigSetParams) -> Result<String> {
    if let Some(text) = &params.text {
        return Ok(text.clone());
    }
    if let Some(edits) = &params.edits {
        return lower_config_edits(&current.text, edits);
    }
    let patch = params.patch.as_deref().unwrap_or_default();
    if !current.exists || orrery_js::string::trim(&current.text).is_empty() {
        let mut out = Json::Object(JsonObject::new());
        for entry in patch {
            let path = split_path(&entry.path)?;
            set_in_plain(&mut out, &path, entry.value.as_ref(), DEEPEST)?;
        }
        return Ok(orrery_yaml::stringify(&out));
    }
    let mut doc = Document::parse(&current.text, ParseOptions::default());
    for entry in patch {
        let path = split_path(&entry.path)?;
        match &entry.value {
            None => {
                doc.delete_in(&path)?;
            }
            // As it is and not as a node, so that a scalar keeps the comment and the quotes of the one before.
            Some(value) => {
                refuse_list_gap(&doc, &path)?;
                refuse_deep(&path, Some(value), DEEPEST)?;
                doc.set_in(&path, value.clone())?;
            }
        }
    }
    Ok(doc.write()?)
}

/// The new bytes of the sidecar. Both modes end up as a plain object that
/// `replace_permission_policy_file` serialises; this produces the JSON that will be validated,
/// and the writer canonicalises it.
fn next_sidecar_text(current: &ConfigDocumentView, params: &ConfigSetParams) -> Result<String> {
    if let Some(text) = &params.text {
        return Ok(text.clone());
    }
    let base = if current.exists && !orrery_js::string::trim(&current.text).is_empty() {
        safe_parse(ConfigDocument::Permissions, &current.text)
    } else {
        None
    };
    let mut out = base
        .filter(|base| base.is_object() || base.is_array())
        .unwrap_or_else(|| Json::Object(JsonObject::new()));
    for entry in params.patch.as_deref().unwrap_or_default() {
        let path = split_path(&entry.path)?;
        set_in_plain(&mut out, &path, entry.value.as_ref(), DEEPEST_SIDECAR)?;
    }
    Ok(format!("{}\n", js::stringify_indent(&out, 2)))
}

/// Schema-check the prospective text, as `{ path, message }` a form can place per field.
fn validate(document: ConfigDocument, text: &str) -> Vec<ConfigValidationError> {
    let raw = match parse_document(document, text) {
        Ok(raw) => raw,
        // A syntax error has no field to sit on, so it is reported at the root; a form shows
        // it above the fields rather than beside one of them.
        Err(error) => {
            return vec![ConfigValidationError {
                path: String::new(),
                message: error.message().to_owned(),
            }];
        }
    };
    match document {
        ConfigDocument::Config => match parse_config(or_empty(Some(&raw))) {
            Ok(config) => config_reference_errors(&config),
            Err(errors) => errors,
        },
        ConfigDocument::Permissions => parse_writable_permissions(or_empty(Some(&raw)))
            .err()
            .unwrap_or_default(),
    }
}

// ------------------------------ plain helpers ------------------------------

/// `value ?? {}`.
pub(crate) fn or_empty(value: Option<&Json>) -> &Json {
    static EMPTY: std::sync::LazyLock<Json> = std::sync::LazyLock::new(|| Json::Object(JsonObject::new()));
    match value {
        None | Some(Json::Null) => &EMPTY,
        Some(value) => value,
    }
}

fn recast<T: DeserializeOwned>(value: &impl Serialize) -> Result<T> {
    js::from_value(js::to_value(value)).map_err(OrreryError::foreign)
}

/// One of the model's types as the wire's type for the same thing.
fn wire<T: DeserializeOwned>(value: &impl Serialize) -> T {
    match recast(value) {
        Ok(value) => value,
        Err(error) => unreachable!("the wire has no form for a permission rule: {}", error.message()),
    }
}

fn stale(message: String, details: Json) -> OrreryError {
    let mut fault = ProtocolFault::new(ProtocolOnlyErrorCode::ConfigStale, message);
    if let Json::Object(details) = details {
        fault.details = Some(details);
    }
    fault.into()
}

fn moved_before_apply() -> OrreryError {
    ProtocolFault::new(
        ProtocolOnlyErrorCode::ConfigStale,
        "saved configuration changed; refresh before applying",
    )
    .into()
}

fn invalid(path: &str, first: &ConfigValidationError, errors: &[ConfigValidationError]) -> OrreryError {
    OrreryError::new(ErrorCode::ConfigInvalid, format!("{path}: {}", first.message))
        .with_details(json!({ "errors": js::to_value(errors) }))
}

/// Refuse an edit made against a revision the file no longer has.
///
/// Called twice per write: once before the lock, where it is a cheap refusal with a message
/// that distinguishes "changed" from "exists now and did not", and once inside it, where it is
/// the one that decides. Outside the lock it can be wrong in only one direction - it can miss
/// a change that lands a moment later, which the in-lock compare then catches.
fn refuse_if_stale(params: &ConfigSetParams, current: &ConfigDocumentView) -> Result<()> {
    if params.expected_revision == current.revision {
        return Ok(());
    }
    let path = &current.path;
    Err(stale(
        if current.exists {
            format!("{path} has changed since you read it: write again against the current revision")
        } else {
            format!("{path} exists now and did not when you read it: write again against the current revision")
        },
        json!({
            "document": params.document.as_str(),
            "expectedRevision": params.expected_revision,
            "actualRevision": current.revision,
        }),
    ))
}

/// The judged (plain-language) rules a document gives Orrery, for comparison (#701 review):
/// the rules the authoritative reader accepts, each agent's in order, as that reader parses them. A
/// document the reader refuses gives no judged rules at all, whatever rows its text holds, so
/// repairing one into a readable document that has judged rules is a change to them.
fn judged_rules(document: ConfigDocument, text: Option<&str>) -> Json {
    let nothing = || json!([]);
    let Some(text) = text.filter(|text| !orrery_js::string::trim(text).is_empty()) else {
        return nothing();
    };
    let Some(raw) = safe_parse(document, text) else {
        return nothing();
    };
    let row = |id: &str, rules: Vec<Json>| (!rules.is_empty()).then(|| json!({ "id": id, "rules": rules }));
    match document {
        ConfigDocument::Permissions => {
            let parsed = PERMISSION_POLICY_FILE_SCHEMA.read::<PermissionPolicyFile>(or_empty(Some(&raw)));
            let Ok(parsed) = parsed else {
                return nothing();
            };
            let rows: Vec<Json> = parsed
                .agents
                .iter()
                .filter_map(|(id, agent)| {
                    row(
                        id,
                        agent
                            .rules
                            .iter()
                            .filter_map(|rule| rule.judged())
                            .map(js::to_value)
                            .collect(),
                    )
                })
                .collect();
            rows.into()
        }
        ConfigDocument::Config => {
            let Ok(parsed) = parse_config(or_empty(Some(&raw))) else {
                return nothing();
            };
            let rows: Vec<Json> = parsed
                .agents
                .iter()
                .filter_map(|agent| {
                    row(
                        &agent.id,
                        agent
                            .permissions
                            .rules
                            .iter()
                            .filter_map(|rule| rule.judged())
                            .map(js::to_value)
                            .collect(),
                    )
                })
                .collect();
            // The judge's own settings too (#701 activation review): its opt-in (`enabled`), provider, key and kinds
            // decide whether these rules decide anything, so changing them takes the same authority.
            match plain_rules_settings(&parsed) {
                Some(settings) => json!({ "settings": settings, "rules": rows }),
                None => rows.into(),
            }
        }
    }
}

fn plain_rules_settings(config: &OrreryConfig) -> Option<Json> {
    config.review.as_ref()?.plain_rules.as_ref().map(js::to_value)
}

/// Whether writing `next` over `current` changes the judged rules Orrery reads (an add, edit, removal or move) or, in the
/// config, the judge's settings under `review.plainRules` (#701). Compared as values as well as text: JSON
/// writes YAML's `.inf` and `.nan` as `null`, and a judge reads a `null` limit as its default. The text also
/// notices a change in the order of keys.
fn changes_judged_rules(document: ConfigDocument, current: &ConfigDocumentView, next: &str) -> bool {
    let current = current.exists.then_some(&*current.text);
    let (before, after) = (judged_rules(document, current), judged_rules(document, Some(next)));
    js::stringify(&before) != js::stringify(&after) || before != after
}

fn parse_document(document: ConfigDocument, text: &str) -> Result<Json> {
    match document {
        ConfigDocument::Config => orrery_yaml::parse(text),
        ConfigDocument::Permissions => {
            js::parse(if text.is_empty() { "{}" } else { text }).map_err(OrreryError::foreign)
        }
    }
}

/// A view as `JSON.stringify` writes it. The value that the schema is asked about knows a date, bytes or a set
/// by its class alone, so where the text holds one it is read again for what JSON makes of it.
fn on_the_wire(mut view: ConfigDocumentView) -> ConfigDocumentView {
    fn holds_instance(value: &Json) -> bool {
        match value {
            Json::Array(items) => items.iter().any(holds_instance),
            Json::Object(_) if matches!(js::Exotic::of(value), Some(js::Exotic::Instance(_))) => true,
            Json::Object(map) => map.values().any(holds_instance),
            _ => false,
        }
    }
    if view.parsed.as_ref().is_some_and(holds_instance)
        && let Ok(value) = orrery_yaml::parse_value(&view.text)
    {
        view.parsed = value.to_json();
    }
    view
}

/// `parsed` is best-effort: a file that does not parse still has `text`, which is what an editor shows.
fn safe_parse(document: ConfigDocument, text: &str) -> Option<Json> {
    parse_document(document, text).ok()
}

/// `hosts[1].transport` or `hosts.1.transport` into `["hosts", 1, "transport"]`. Both
/// spellings are accepted because the schema description writes `hosts[]` and a form that
/// substitutes an index will produce either. A segment that names an object's prototype is
/// refused: following one in JavaScript would write into every object in the process.
pub fn split_path(path: &str) -> Result<Vec<Key>> {
    let mut dotted = String::with_capacity(path.len());
    let mut rest = path;
    while let Some(open) = rest.find('[') {
        let (before, from) = rest.split_at(open);
        dotted.push_str(before);
        let digits = from[1..].bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && from[1 + digits..].starts_with(']') {
            dotted.push('.');
            dotted.push_str(&from[1..=digits]);
            rest = &from[digits + 2..];
        } else {
            dotted.push('[');
            rest = &from[1..];
        }
    }
    dotted.push_str(rest);
    let out: Vec<Key> = dotted
        .split('.')
        .filter(|segment| !segment.is_empty())
        .map(|segment| {
            if segment.bytes().all(|byte| byte.is_ascii_digit()) {
                // All digits, so this always parses; a very long one is a rounded number, as in JavaScript.
                Key::Number(segment.parse().unwrap_or(f64::INFINITY))
            } else {
                Key::String(segment.to_owned())
            }
        })
        .collect();
    let unsafe_key = |key: &Key| matches!(key, Key::String(key) if UNSAFE_KEYS.contains(&&**key));
    if out.is_empty() || out.iter().any(unsafe_key) {
        return Err(not_a_field_path(path));
    }
    Ok(out)
}

fn not_a_field_path(path: &str) -> OrreryError {
    OrreryError::new(ErrorCode::ConfigInvalid, format!("'{path}' is not a field path"))
        .with_details(json!({ "path": path }))
}

/// A path as [`split_path`] takes it, like `dotted_path` of a schema's.
fn dotted(path: &[Key]) -> String {
    let mut out = String::new();
    for key in path {
        match key {
            Key::Number(index) => out.push_str(&format!("[{}]", orrery_js::number::to_string(*index))),
            Key::String(key) => {
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(key);
            }
        }
    }
    out
}

/// A list takes an index it has, or the next one. Anything further would have to be filled in
/// between, so one short path could ask for a list of any size.
fn assert_list_key(path: &[Key], at: usize, length: usize) -> Result<()> {
    let Key::Number(index) = path[at] else {
        return Err(not_a_field_path(&dotted(path)));
    };
    if index > length as f64 {
        let path = dotted(path);
        return Err(OrreryError::new(
            ErrorCode::ConfigInvalid,
            format!("'{path}' skips list entries: the next free index there is {length}"),
        )
        .with_details(json!({ "path": path })));
    }
    Ok(())
}

/// [`assert_list_key`] for every list `path` goes through in a YAML document, or would make there.
fn refuse_list_gap(doc: &Document, path: &[Key]) -> Result<()> {
    for (at, key) in path.iter().enumerate() {
        match doc.get_in(&path[..at]) {
            Some(Node::Seq(list)) => assert_list_key(path, at, list.len())?,
            Some(Node::Map(_)) => {}
            _ if matches!(key, Key::Number(_)) => assert_list_key(path, at, 0)?,
            _ => {}
        }
    }
    Ok(())
}

/// The same for a plain object.
fn refuse_plain_list_gap(target: &Json, path: &[Key]) -> Result<()> {
    let mut node = Some(target);
    for (at, key) in path.iter().enumerate() {
        node = match node {
            Some(Json::Array(list)) => {
                assert_list_key(path, at, list.len())?;
                js::array_index(&key_text(key)).and_then(|index| list.get(index as usize))
            }
            Some(Json::Object(map)) => map.get(&key_text(key)),
            // What is not there is made as the next key asks: a number makes a list, and an empty one.
            _ => {
                if matches!(key, Key::Number(_)) {
                    assert_list_key(path, at, 0)?;
                }
                None
            }
        };
    }
    Ok(())
}

fn key_text(key: &Key) -> String {
    match key {
        Key::String(key) => key.clone(),
        Key::Number(key) => orrery_js::number::to_string(*key),
    }
}

/// How deep a patched document may be nested: a little more than orrery-yaml reads of a text, and all that is
/// read of a sidecar. The TypeScript gives up with the same words, for a configuration a few levels before this.
const DEEPEST: usize = 800;
const DEEPEST_SIDECAR: usize = js::MAX_DEPTH;

/// Fails for a value that would be deeper than `deepest` at the end of `path`. Without this check a path of many
/// thousand names would end the process, which writes and drops a document level by level.
fn refuse_deep(path: &[Key], value: Option<&Json>, deepest: usize) -> Result<()> {
    fn depth(value: &Json) -> usize {
        match value {
            Json::Array(items) => 1 + items.iter().map(depth).max().unwrap_or(0),
            Json::Object(map) => 1 + map.values().map(depth).max().unwrap_or(0),
            _ => 0,
        }
    }
    if path.len() + value.map_or(0, depth) > deepest {
        return Err(OrreryError::plain("Maximum call stack size exceeded"));
    }
    Ok(())
}

/// `set_in`/`delete_in` for a plain object, for the two cases with no YAML document to edit. It may become
/// `deepest` levels deep.
fn set_in_plain(target: &mut Json, path: &[Key], value: Option<&Json>, deepest: usize) -> Result<()> {
    refuse_plain_list_gap(target, path)?;
    refuse_deep(path, value, deepest)?;
    let Some((last, parents)) = path.split_last() else {
        return Ok(());
    };
    let mut node = target;
    for (index, key) in parents.iter().enumerate() {
        let empty = match path[index + 1] {
            Key::Number(_) => Json::Array(Vec::new()),
            Key::String(_) => Json::Object(JsonObject::new()),
        };
        let key = key_text(key);
        let holds_more = plain_member(node, &key).is_some_and(|next| next.is_object() || next.is_array());
        if !holds_more {
            put_member(node, &key, empty);
        }
        let Some(next) = plain_member(node, &key) else {
            return Ok(());
        };
        node = next;
    }
    let last = key_text(last);
    match value {
        Some(value) => put_member(node, &last, value.clone()),
        None => remove_member(node, &last),
    }
    Ok(())
}

fn plain_member<'a>(node: &'a mut Json, key: &str) -> Option<&'a mut Json> {
    match node {
        Json::Object(map) => map.get_mut(key),
        Json::Array(list) => list.get_mut(js::array_index(key)? as usize),
        _ => None,
    }
}

/// `node[key] = value`, where `key` is an index that an array has or its next one.
fn put_member(node: &mut Json, key: &str, value: Json) {
    match node {
        Json::Object(map) => {
            let fresh = !map.contains_key(key);
            map.insert(key.to_owned(), value);
            if fresh && js::array_index(key).is_some() {
                js::order_index_keys(map);
            }
        }
        Json::Array(list) => {
            let at = js::array_index(key).map(|index| index as usize);
            match at.and_then(|at| list.get_mut(at)) {
                Some(item) => *item = value,
                None => list.push(value),
            }
        }
        _ => {}
    }
}

fn remove_member(node: &mut Json, key: &str) {
    match node {
        Json::Object(map) => {
            map.shift_remove(key);
        }
        Json::Array(list) => {
            if let Some(item) = js::array_index(key).and_then(|index| list.get_mut(index as usize)) {
                *item = Json::Null;
            }
        }
        _ => {}
    }
}

/// tmp + rename, so a reader never sees half a config file.
async fn write_atomically(file: &str, text: &str, authorize: impl AsyncFn() -> Result<()>) -> Result<()> {
    let tmp = write_beside(file, to_utf8(text).into_owned()).await?;
    let written = async {
        authorize().await?;
        put_in_place(&tmp, file).await
    }
    .await;
    fs::rm(&tmp, fs::RmOptions::force()).await?;
    written
}

/// YAML null/empty documents use schema defaults; syntax failures keep `None` and fail validation.
fn configuration_value(view: &ConfigDocumentView) -> Option<Json> {
    if !view.exists || view.parsed == Some(Json::Null) {
        Some(Json::Object(JsonObject::new()))
    } else {
        view.parsed.clone()
    }
}
