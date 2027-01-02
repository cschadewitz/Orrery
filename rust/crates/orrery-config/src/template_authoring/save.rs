//! Writing sources: under the configuration's lock, and only what was reviewed.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::Result;
use orrery_protocol::generated::config::ConfigApplyResultOutcome;
use orrery_protocol::{
    ConfigApplyParams, ConfigApplyResult, TemplateDeleteParams, TemplateDeleteResult, TemplatePublicationParams,
    TemplateSaveResult, TemplateSourceCandidate,
};
use orrery_sys::fs;

use super::Templates;
use super::catalog::{Loaded, Mode, Uses};
use super::rewrite::use_label;
use crate::refusals::{invalid, one_or, stale};
use crate::source_files::atomic_source;
use crate::{Check, exclusive};

const DELETE_AGAIN: &str = "Prompt template changed since it was read. Read the catalog and review the delete again.";

/// Refuses a template that something uses, or may use.
fn unused(name: &str, uses: &Uses) -> Result<()> {
    if !uses.used_by.is_empty() {
        let used_by: Vec<String> = uses.used_by.iter().map(|used_by| use_label(used_by)).collect();
        return Err(invalid(format!(
            "Prompt template {name} is used by {}. Choose another template there first, then delete it.",
            used_by.join(", ")
        )));
    }
    // Fail closed: a source that cannot be read for references may use this template.
    if !uses.unchecked.is_empty() {
        return Err(unchecked(&uses.unchecked, "delete it"));
    }
    Ok(())
}

/// Some sources do not parse, so nobody knows whether they use the template.
pub(super) fn unchecked(paths: &[String], then: &str) -> orrery_base::OrreryError {
    invalid(format!(
        "Could not check {} for uses of this template, because {} not parse. Repair {} first, then {then}.",
        paths.join(", "),
        one_or(paths.len(), "it does", "they do"),
        one_or(paths.len(), "it", "them"),
    ))
}

impl Templates {
    pub(super) async fn save(
        &self,
        candidate: &TemplateSourceCandidate,
        candidate_revision: String,
        authorize: &Check,
    ) -> Result<TemplateSaveResult> {
        exclusive(&*self.options.host, async || {
            authorize().await?;
            let loaded = self.loaded(&candidate.target, Mode::Write).await?;
            let reviewed = self.candidate(&loaded, candidate)?;
            if reviewed.review.candidate_revision != candidate_revision {
                return Err(stale("Reviewed template content changed."));
            }
            if let Some(wrong) = reviewed.review.errors.first() {
                return Err(invalid(format!(
                    "Template validation refused this source. {} The draft is kept.",
                    wrong.message
                )));
            }
            // A new template (#1379) saves into a folder that already exists; none is made.
            self.writable(&reviewed.path).await?;
            authorize().await?;
            self.current(candidate).await?;
            atomic_source(&reviewed.path, &candidate.text, !reviewed.saved).await?;
            self.record_history([(&*candidate.key, &*reviewed.revision)], None)
                .await?;
            self.pending.borrow_mut().shift_remove(&candidate.key);
            self.options.host.changed().await?;
            let snapshot = self.loaded(&candidate.target, Mode::Write).await?.snapshot;
            authorize().await?;
            let saved = snapshot.assets.iter().find(|asset| asset.key == candidate.key);
            if snapshot.generation != candidate.expected_config_generation
                || saved.is_none_or(|asset| asset.revision != reviewed.revision)
            {
                return Err(stale(
                    "Saved source changed before acknowledgement. Read and reconcile.",
                ));
            }
            Ok(TemplateSaveResult {
                candidate_revision,
                snapshot,
            })
        })
        .await
    }

    pub(super) async fn remove(
        &self,
        params: &TemplateDeleteParams,
        authorize: &Check,
    ) -> Result<TemplateDeleteResult> {
        exclusive(&*self.options.host, async || {
            authorize().await?;
            let loaded = self.current(params).await?;
            let as_read = |loaded: &Loaded| {
                let source = loaded.source(&params.key);
                let source = source.filter(|source| source.revision == params.expected_source_revision);
                source.cloned().ok_or_else(|| stale(DELETE_AGAIN))
            };
            let source = as_read(&loaded)?;
            let path = self.display(&source.path);
            let uses = self.uses(&loaded, &source.key);
            if params.validate_only == Some(true) {
                return Ok(TemplateDeleteResult {
                    written: false,
                    path,
                    used_by: uses.used_by,
                    unchecked: uses.unchecked,
                    snapshot: loaded.snapshot,
                });
            }
            let name = source.id().unwrap_or(&path);
            unused(name, &uses)?;
            self.writable(&source.path).await?;
            let reviewed = fs::lstat(&source.path).await?;
            if !reviewed.is_file() || reviewed.is_symbolic_link() {
                return Err(invalid("Prompt template is no longer a regular file."));
            }
            authorize().await?;
            // The final guard: the same fence, the same bytes, a complete scan with no use, the same file.
            let current = self.current(params).await?;
            as_read(&current)?;
            unused(name, &self.uses(&current, &params.key))?;
            let now = fs::lstat(&source.path).await?;
            if !now.is_file() || now.is_symbolic_link() || (now.dev, now.ino) != (reviewed.dev, reviewed.ino) {
                return Err(stale(
                    "Prompt template file was replaced since it was read. Read the catalog and review the delete again.",
                ));
            }
            fs::unlink(&source.path).await?;
            self.options.host.changed().await?;
            let snapshot = self.loaded(&params.target, Mode::Write).await?.snapshot;
            authorize().await?;
            if snapshot.assets.iter().any(|asset| asset.key == params.key) {
                return Err(stale(
                    "Prompt template came back before acknowledgement. Read and reconcile.",
                ));
            }
            Ok(TemplateDeleteResult {
                written: true,
                path,
                used_by: Vec::new(),
                unchecked: Vec::new(),
                snapshot,
            })
        })
        .await
    }

    pub(super) async fn publish(
        self: Rc<Self>,
        params: TemplatePublicationParams,
        authorize: Check,
    ) -> Result<ConfigApplyResult> {
        let validate_only = params.validate_only.unwrap_or(false);
        let apply = ConfigApplyParams {
            validate_only: Some(validate_only),
            ..ConfigApplyParams::new(
                params.expected_config_revision.clone(),
                params.expected_config_generation.clone(),
            )
        };
        let params = Rc::new(params);
        // The key and revision of each source, as the last check found them.
        let reviewed: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
        let recheck: Check = {
            let (templates, reviewed) = (self.clone(), reviewed.clone());
            Rc::new(move || {
                let (templates, reviewed) = (templates.clone(), reviewed.clone());
                let (params, authorize) = (params.clone(), authorize.clone());
                Box::pin(async move {
                    authorize().await?;
                    let current = templates.current(&*params).await?;
                    if current.snapshot.config_revision != params.expected_config_revision {
                        return Err(stale("Saved configuration changed."));
                    }
                    if let Some(wrong) = current.snapshot.errors.first() {
                        return Err(invalid(format!(
                            "Saved catalog is invalid. {} Then apply again.",
                            wrong.message
                        )));
                    }
                    let sources = current.sources.into_iter();
                    reviewed.replace(sources.map(|source| (source.key, source.revision)).collect());
                    Ok(())
                })
            })
        };
        let host = &self.options.host;
        exclusive(&**host, async || {
            recheck().await?;
            let result = host.clone().apply_locked(apply, Some(recheck)).await?;
            if !validate_only && result.outcome == ConfigApplyResultOutcome::Applied {
                let reviewed = reviewed.take();
                let revisions = reviewed.iter().map(|(key, revision)| (&**key, &**revision));
                self.record_history(revisions, Some(&result.status.active_generation))
                    .await?;
            }
            Ok(result)
        })
        .await
    }
}
