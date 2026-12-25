//! Deleting a published workflow (#1378).

use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, Result, node_path};
use orrery_core::util::hash::sha256;
use orrery_core::workflow::parse_workflow;
use orrery_protocol::{ConfigApplyResult, WorkflowDeleteParams, WorkflowDeleteResult};
use orrery_sys::fs;

use super::files::{DraftsFolder, WorkflowSource};
use super::references::{deletable, workflow_refs};
use super::undo::{Failed, Undo};
use super::{DraftCaller, Drafts, MAX_TEXT};
use crate::refusals::{invalid, stale};
use crate::source_files::{if_present, present, read_bounded};
use crate::{Check, activate, config_of, exclusive};

const DELETING: Failed = Failed {
    what: "Deleting",
    undoing: "put back",
    remedy: |files| format!("Restore {files} by hand."),
};

const REVIEW_AGAIN: &str = "The workflow changed since it was reviewed. Review the delete again.";

impl Drafts {
    pub(super) async fn delete_workflow(
        &self,
        params: &WorkflowDeleteParams,
        caller: &DraftCaller,
    ) -> Result<WorkflowDeleteResult> {
        exclusive(&*self.options.host, async || {
            (caller.write)().await?;
            let source = self.editable(&params.workflow_id).await?;
            if source.created.is_some() {
                return Err(invalid(format!(
                    "The workflow '{}' was never published. Discard its draft instead.",
                    params.workflow_id
                )));
            }
            self.locked(&source, &params.workflow_id, DraftsFolder::Make, async || {
                self.delete_locked(&source, params, caller).await
            })
            .await
        })
        .await
    }

    async fn delete_locked(
        &self,
        source: &WorkflowSource,
        params: &WorkflowDeleteParams,
        caller: &DraftCaller,
    ) -> Result<WorkflowDeleteResult> {
        let workflow_id = &params.workflow_id;
        let (review, _) = self.delete_review(source, workflow_id).await?;
        if params.validate_only == Some(true) {
            (caller.read)().await?;
            return Ok(review);
        }
        let as_reviewed = |review: &WorkflowDeleteResult| {
            if params.expected_source_revision.as_ref() != Some(&review.source_revision) {
                return Err(stale(REVIEW_AGAIN));
            }
            deletable(workflow_id, review)
        };
        as_reviewed(&review)?;
        let config = self.options.host.read_config().await?;
        let Some(generation) = config.generation else {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "Deleting a workflow needs configuration generations.",
            ));
        };
        let layout_path = self.layout_path(&source.path, workflow_id);
        self.contained(&source.path, "The workflow").await?;
        self.contained(&layout_path, "The workflow's layout file").await?;
        self.writable(&source.path).await?;
        let reviewed = fs::lstat(&source.path).await?;
        if !reviewed.is_file() || reviewed.is_symbolic_link() {
            return Err(invalid("The workflow is no longer a regular file."));
        }
        let layout = if_present(read_bounded(&layout_path, MAX_TEXT).await)?;
        (caller.write)().await?;
        // The final guard: the same bytes, the same file, and still nothing that refers to it.
        let (current, checked) = self.delete_review(source, workflow_id).await?;
        as_reviewed(&current)?;
        let now = fs::lstat(&source.path).await?;
        if !now.is_file() || now.is_symbolic_link() || (now.dev, now.ino) != (reviewed.dev, reviewed.ino) {
            return Err(stale(
                "The workflow file was replaced since it was reviewed. Review the delete again.",
            ));
        }
        fs::unlink(&source.path).await?;
        let mut removed_layout = None;
        let activated = async {
            if let Some(layout) = layout {
                fs::unlink(&layout_path).await?;
                removed_layout = Some(layout);
            }
            let recheck = still_gone(caller.write.clone(), source.path.clone());
            let (revision, generation) = (config.config.revision, generation.active_generation);
            let refused = "the configuration without this workflow";
            activate(&self.options.host, revision, generation, recheck, refused).await
        }
        .await;
        let apply: ConfigApplyResult = match activated {
            Ok(apply) => apply,
            Err(cause) => {
                // Put back what this delete removed - the bytes the final check read - unless something
                // has since been written there.
                let mut undo = Undo::new(self);
                undo.removal(&source.path, &checked).await;
                if let Some(layout) = &removed_layout {
                    undo.removal(&layout_path, layout).await;
                }
                return Err(undo.failure(cause, &DELETING));
            }
        };
        Ok(WorkflowDeleteResult {
            deleted: true,
            apply: Some(apply),
            ..review
        })
    }

    /// What refers to a published workflow, and the text of the file read for it.
    async fn delete_review(
        &self,
        source: &WorkflowSource,
        workflow_id: &str,
    ) -> Result<(WorkflowDeleteResult, String)> {
        let config = config_of(&self.options.host.read_config().await?)?;
        let text = read_bounded(&source.path, MAX_TEXT).await?;
        let mut used_by = Vec::new();
        for (setting, value) in [
            ("workflow", &config.program.workflow),
            ("itemWorkflow", &config.program.item_workflow),
        ] {
            if value == workflow_id {
                used_by.push(format!("setting:program.{setting}"));
            }
        }
        let mut unchecked = Vec::new();
        let this = node_path::resolve(&[&source.path]);
        for path in self.workflow_files(&config.workflows).await? {
            if node_path::resolve(&[&path]) == this {
                continue;
            }
            let other = read_bounded(&path, MAX_TEXT).await;
            let Ok(other) = other.and_then(|text| parse_workflow(&text, &path)) else {
                unchecked.push(self.shown(&path));
                continue;
            };
            if other.id == workflow_id {
                used_by.push(format!("file:{}", self.shown(&path)));
                continue;
            }
            let refs = workflow_refs(&other, workflow_id);
            let named = |node: &String| format!("workflow:{}:{node}", other.id);
            used_by.extend(refs.uses.iter().map(named));
            // A workflow chosen at run time may be this one: unchecked, not unused.
            unchecked.extend(refs.dynamic.iter().map(named));
        }
        let drafts = self.count_drafts(source, workflow_id).await?;
        let review = WorkflowDeleteResult::new(
            false,
            self.shown(&source.path),
            sha256(&text),
            used_by,
            unchecked,
            drafts,
        );
        Ok((review, text))
    }
}

fn still_gone(write: Check, path: String) -> Check {
    Rc::new(move || {
        let (write, path) = (write.clone(), path.clone());
        Box::pin(async move {
            write().await?;
            if present(&path).await? {
                return Err(stale("A workflow file appeared at the deleted path during activation."));
            }
            Ok(())
        })
    })
}
