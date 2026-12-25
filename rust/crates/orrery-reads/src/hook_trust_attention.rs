//! Hooks (#1934, experimental flag `hooks`; docs/hooks.md): the untrusted hooks the owner should
//! see. Each time a configuration generation is loaded or applied, every enabled hook it declares
//! in a counted source (the configuration's own, and its workflows' and nodes') is checked
//! against the trust store, which re-reads and re-digests each original program. A hook that is
//! not trusted, whether never trusted, revoked, or edited since it was trusted, becomes an
//! attention item: a warning naming the hook's reference and why, logged once per item, and kept
//! in `items()` for the surfaces that show it (protocol 2.132-2.134, #1944; the app, #1946).
//! Nothing here writes to the store, and nothing here can make a hook run.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{Logger, Result, json};
use orrery_core::hooks::{DeclaredHook, HookOrigin, daemon_hooks, hook_sources, workflow_hooks};
use orrery_core::workflow::WorkflowRegistry;
use orrery_model::{HookSource, OrreryConfig};
use orrery_store::{HookTrustCheck, HookTrustStore, HookUntrustedReason};

use crate::hook_trust::hook_trust_context;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookTrustAttentionItem {
    pub r#ref: String,
    pub reason: HookUntrustedReason,
}

pub struct HookTrustAttentionOptions {
    pub store: Rc<HookTrustStore>,
    /// The configuration file's directory, for `${ORRERY_CONFIG_DIR}` and `${ORRERY_HOOKS_DIR}`.
    pub config_dir: String,
    pub logger: Option<Rc<dyn Logger>>,
}

/// The source, as `hooks.sources` names it, that a hook declared at `origin` counts under.
pub fn hook_source_of(origin: &HookOrigin) -> HookSource {
    match origin {
        HookOrigin::Daemon => HookSource::Daemon,
        HookOrigin::Workflow { .. } => HookSource::Workflow,
        HookOrigin::Node { .. } => HookSource::Node,
    }
}

/// Every hook a generation declares, in scope then declaration order, whatever `hooks.sources` counts.
pub fn declared_hooks(config: &OrreryConfig, workflows: &WorkflowRegistry) -> Vec<DeclaredHook> {
    let mut hooks = daemon_hooks(config.hooks.as_ref());
    hooks.extend(workflows.list().flat_map(|workflow| workflow_hooks(workflow)));
    hooks
}

/// The hooks of `config` and `workflows` that could run: enabled, in a counted source.
pub fn reviewed_hooks(config: &OrreryConfig, workflows: &WorkflowRegistry) -> Vec<DeclaredHook> {
    let sources = hook_sources(config.hooks.as_ref());
    let mut hooks = declared_hooks(config, workflows);
    hooks.retain(|hook| sources.contains(&hook_source_of(&hook.origin)) && hook.definition.enabled != Some(false));
    hooks
}

pub struct HookTrustAttention {
    options: HookTrustAttentionOptions,
    current: RefCell<Vec<HookTrustAttentionItem>>,
    /// How many reviews have begun, and which of them `current` is from.
    begun: Cell<u64>,
    shown: Cell<u64>,
}

impl HookTrustAttention {
    pub fn new(options: HookTrustAttentionOptions) -> Self {
        HookTrustAttention {
            options,
            current: RefCell::default(),
            begun: Cell::default(),
            shown: Cell::default(),
        }
    }

    /// The attention items of the last review.
    pub fn items(&self) -> Vec<HookTrustAttentionItem> {
        self.current.borrow().clone()
    }

    /// Check every hook of a loaded generation; log each item not already raised. Where a later review has
    /// overtaken this one, what it found stays: on Node's one loop the two go in step, on several threads not.
    pub async fn review(
        &self,
        config: &OrreryConfig,
        workflows: &WorkflowRegistry,
    ) -> Result<Vec<HookTrustAttentionItem>> {
        let review = self.begun.get() + 1;
        self.begun.set(review);
        let hooks = reviewed_hooks(config, workflows);
        let context = hook_trust_context(config, &self.options.config_dir);
        let checks = self.options.store.review(&hooks, &context.variables).await?;
        let untrusted = |check| match check {
            HookTrustCheck::Trusted(_) => None,
            HookTrustCheck::Untrusted { r#ref, reason } => Some(HookTrustAttentionItem { r#ref, reason }),
        };
        let items: Vec<_> = checks.into_iter().filter_map(untrusted).collect();
        if review < self.shown.get() {
            return Ok(items);
        }
        self.shown.set(review);
        let raised = self.current.replace(items.clone());
        if let Some(logger) = &self.options.logger {
            for HookTrustAttentionItem { r#ref, reason } in items.iter().filter(|item| !raised.contains(item)) {
                logger.warn(
                    &format!(
                        "hook {ref} is not trusted ({reason}); it will not run until the owner trusts it with orrery hooks trust {ref}"
                    ),
                    json!({ "hook": r#ref, "reason": reason.as_str() }),
                );
            }
        }
        Ok(items)
    }
}
