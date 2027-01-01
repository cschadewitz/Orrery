//! Hooks (#1934, experimental flag `hooks`; docs/hooks.md): the daemon's hook trust, wired by `serve`
//! only while the flag is on. With it off nothing here is constructed and the store's `hooks`
//! directory is never opened. From packages/cli/src/hook-trust-serve.ts.
//!
//! Every generation the daemon loads or applies is reviewed against the trust store: each hook that is
//! not trusted, added or edited ones and edited originals included, is logged as an attention item
//! (`HookTrustAttention`). Nothing here grants trust: `config.apply` never does, whoever applies, and a
//! hook stays pending until the owner trusts exactly the definition and program they reviewed
//! (`orrery hooks trust`).
//!
//! The hook reads (#1938) are built over the same store: `hooks_source` gives the daemon what its
//! `hooks.list` and `hooks.get` read, read-only like everything else here.
//!
//! The owner's acts (#1944, protocol 2.132-2.134) are offered beside them: `hooks.trust` and
//! `hooks.revoke` on this same store and `hooks.deliveries.retry` on the store's hook journal. The
//! daemon keeps them only when it has `control`, never `--read-only`. Live dispatch and the hook gates
//! (#1950) are wired beside these by `hook_dispatch_serve`, over this same store and journal.
//!
//! `hooks.test` is offered only where live dispatch is wired: its test source carries the
//! authoritative writable-roots resolver, and `hooks_source` takes it. Without one (`--read-only`),
//! the method is not in the daemon's table.

use std::rc::Rc;

use orrery_admission::configuration_generation::ConfigurationGenerations;
use orrery_base::{Logger, Result, json, spawn};
use orrery_control::hooks_model::{HooksActsSource, HooksModel, HooksModelOptions, HooksTestSource};
use orrery_core::features::feature_enabled;
use orrery_core::hooks::HOOKS_FLAG;
use orrery_reads::hook_trust_attention::{HookTrustAttention, HookTrustAttentionOptions};
use orrery_store::{HookJournal, HookTrustStore, HookTrustStoreOptions, open_hook_journal, open_hook_trust_store};

use crate::bootstrap::App;
use crate::hook_mcp_serve::hook_server_definition;
use crate::store_privacy::store_privacy;

/// What the daemon knows of the owner's trust in its hooks.
#[derive(Clone)]
pub struct DaemonHookTrust {
    pub store: Rc<HookTrustStore>,
    /// The store's hook journal: one instance for the reads, the acts and live dispatch (#1950).
    pub journal: Rc<dyn HookJournal>,
    pub attention: Rc<HookTrustAttention>,
    config_dir: String,
    generations: Rc<ConfigurationGenerations>,
    logger: Rc<dyn Logger>,
}

/// The daemon's hook trust for the store at `store_dir`, or `None` with the flag off.
pub fn daemon_hook_trust(app: &App, store_dir: &str) -> Result<Option<DaemonHookTrust>> {
    if !feature_enabled(HOOKS_FLAG) {
        return Ok(None);
    }
    // As the active generation defines it: a server changed since ends trust in the hooks that use it.
    let generations = app.generations.clone();
    let server_definition = move |server: &str| hook_server_definition(&generations.current().snapshot.config, server);
    let options = HookTrustStoreOptions {
        privacy: store_privacy(),
        server_definition: Some(Rc::new(server_definition)),
        ..HookTrustStoreOptions::default()
    };
    let store = Rc::new(open_hook_trust_store(store_dir, options)?);
    let attention = HookTrustAttention::new(HookTrustAttentionOptions {
        store: store.clone(),
        config_dir: app.config_dir.clone(),
        logger: Some(app.logger.clone()),
    });
    Ok(Some(DaemonHookTrust {
        store,
        journal: Rc::new(open_hook_journal(store_dir, None)),
        attention: Rc::new(attention),
        config_dir: app.config_dir.clone(),
        generations: app.generations.clone(),
        logger: app.logger.clone(),
    }))
}

impl DaemonHookTrust {
    fn review(&self) {
        let current = self.generations.current();
        let (attention, logger) = (self.attention.clone(), self.logger.clone());
        spawn(async move {
            let reviewed = attention.review(&current.snapshot.config, &current.workflows).await;
            if let Err(error) = reviewed {
                logger.warn(
                    "hook trust could not be reviewed; no hook runs until it can be",
                    json!({ "error": error.message() }),
                );
            }
        });
    }

    /// Review the active generation now and after every change.
    pub fn start(&self) {
        self.review();
        let trust = self.clone();
        self.generations.on_change(move |_| trust.review()).detach();
    }

    /// The hook reads (#1938, protocol 2.130) over the active generation, this trust store and the
    /// store's hook journal, and the owner's acts, which a daemon without `control` takes out.
    /// `hooks.test` is offered only with `test`, live dispatch's source (#1944).
    pub fn hooks_source(&self, test: Option<HooksTestSource>) -> HooksModelOptions {
        let generations = self.generations.clone();
        HooksModelOptions {
            generation: Rc::new(move || generations.current()),
            config_dir: self.config_dir.clone(),
            trust: self.store.clone(),
            journal: Some(self.journal.clone()),
            acts: Some(HooksActsSource {
                store: self.store.clone(),
                journal: Some(self.journal.clone()),
                // Only from live dispatch, whose writable-roots resolver is authoritative (#1944).
                test,
            }),
            clock: None,
        }
    }

    /// `hooks.changed` is said for each generation the daemon activates, and a trust or revoke through
    /// the daemon (#1944) settles or raises attention items now.
    pub fn follow(&self, model: &Rc<HooksModel>) {
        let changed = Rc::downgrade(model);
        let activated = self.generations.on_change(move |_| {
            if let Some(model) = changed.upgrade() {
                model.changed();
            }
        });
        activated.detach();
        let trust = self.clone();
        model.on_change(move |_| trust.review()).detach();
    }
}
