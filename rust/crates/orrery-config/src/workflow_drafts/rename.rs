//! Renaming a published workflow, and every reference to it (#1378).

use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, Result, json, node_path};
use orrery_core::util::hash::sha256;
use orrery_core::workflow::parse_workflow;
use orrery_js::json as js;
use orrery_protocol::{ConfigApplyResult, DraftLayout, WorkflowRenameParams, WorkflowRenameResult};
use orrery_sys::fs;
use orrery_yaml::{Document, ParseOptions, path};

use super::files::{DraftsFolder, WorkflowSource, empty_layout, layout_file_text, parse_layout_file};
use super::references::{renamable, rewrite_refs, workflow_refs};
use super::target::covered_by;
use super::undo::{Failed, Undo};
use super::{DraftCaller, Drafts, MAX_TEXT, file_exists};
use crate::refusals::{invalid, stale};
use crate::source_files::{atomic_source, if_present, present, read_bounded};
use crate::{Check, activate, config_of, exclusive};

const RENAMING: Failed = Failed {
    what: "Renaming",
    undoing: "put back",
    remedy: |files| format!("Restore {files} by hand."),
};

const REVIEW_AGAIN: &str =
    "The workflow, a file it updates or the configuration changed since review. Review the rename again.";

/// A file a rename rewrites, with the bytes it was read as.
struct Rewrite {
    path: String,
    text: String,
    next: String,
}

/// The rename's review and every file it would write, with the bytes each was read as.
struct Plan {
    review: WorkflowRenameResult,
    new_path: String,
    text: String,
    next: String,
    files: Vec<Rewrite>,
    config: Option<Rewrite>,
    layout: Option<String>,
}

/// Every write, with what was there before (`None`: nothing), undone newest first and
/// only while the bytes on disk are still the ones this rename wrote.
#[derive(Clone)]
struct Write {
    path: String,
    text: String,
    previous: Option<String>,
}

#[derive(Default)]
struct Moves {
    written: Vec<Write>,
    /// The path and the text of each file it removed.
    removed: Vec<(String, String)>,
}

impl Moves {
    async fn write(&mut self, path: &str, text: &str, previous: Option<&str>) -> Result<()> {
        atomic_source(path, text, previous.is_none()).await?;
        self.written.push(Write {
            path: path.to_owned(),
            text: text.to_owned(),
            previous: previous.map(str::to_owned),
        });
        Ok(())
    }

    async fn remove(&mut self, path: &str, text: &str) -> Result<()> {
        fs::unlink(path).await?;
        self.removed.push((path.to_owned(), text.to_owned()));
        Ok(())
    }
}

impl Drafts {
    pub(super) async fn rename_workflow(
        &self,
        params: &WorkflowRenameParams,
        caller: &DraftCaller,
    ) -> Result<WorkflowRenameResult> {
        exclusive(&*self.options.host, async || {
            (caller.write)().await?;
            let workflow_id = &params.workflow_id;
            if params.new_id == *workflow_id {
                return Err(invalid("The new id is the same as the old one."));
            }
            let source = self.editable(workflow_id).await?;
            if source.created.is_some() {
                return Err(invalid(format!(
                    "The workflow '{workflow_id}' was never published. Rename its draft instead."
                )));
            }
            self.locked(&source, workflow_id, DraftsFolder::Make, async || {
                self.rename_locked(&source, params, caller).await
            })
            .await
        })
        .await
    }

    async fn rename_locked(
        &self,
        source: &WorkflowSource,
        params: &WorkflowRenameParams,
        caller: &DraftCaller,
    ) -> Result<WorkflowRenameResult> {
        let (workflow_id, new_id) = (&params.workflow_id, &params.new_id);
        let plan = self.rename_plan(source, workflow_id, new_id).await?;
        if params.validate_only == Some(true) {
            (caller.read)().await?;
            return Ok(plan.review);
        }
        let as_reviewed = |plan: &Plan| {
            if params.review_token.as_ref() != Some(&plan.review.review_token) {
                return Err(stale(REVIEW_AGAIN));
            }
            renamable(workflow_id, &plan.review)
        };
        as_reviewed(&plan)?;
        let config = self.options.host.read_config().await?;
        let Some(generation) = config.generation else {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "Renaming a workflow needs configuration generations.",
            ));
        };
        let old_layout = self.layout_path(&source.path, workflow_id);
        let new_layout = self.layout_path(&plan.new_path, new_id);
        for (path, what) in [
            (&source.path, "The workflow"),
            (&plan.new_path, "The renamed workflow"),
            (&old_layout, "The workflow's layout file"),
            (&new_layout, "The renamed workflow's layout file"),
        ] {
            self.contained(path, what).await?;
        }
        for file in &plan.files {
            self.contained(&file.path, "A workflow that refers to it").await?;
        }
        if let Some(config) = &plan.config {
            self.contained(&config.path, "The configuration file").await?;
        }
        for file in &plan.files {
            self.writable(&file.path).await?;
        }
        self.writable(&source.path).await?;
        (caller.write)().await?;
        // The final guard: the same token over the same bytes, still nothing unchecked or drafted.
        let current = self.rename_plan(source, workflow_id, new_id).await?;
        as_reviewed(&current)?;

        let mut moves = Moves::default();
        let renamed: Result<ConfigApplyResult> = async {
            for file in &current.files {
                moves.write(&file.path, &file.next, Some(&file.text)).await?;
            }
            if let Some(config) = &current.config {
                moves.write(&config.path, &config.next, Some(&config.text)).await?;
            }
            if plan.new_path == source.path {
                moves.write(&source.path, &current.next, Some(&current.text)).await?;
            } else {
                let moved = moves.write(&plan.new_path, &current.next, None).await;
                moved.map_err(|error| {
                    if error.is_errno("EEXIST") {
                        invalid(file_exists(&plan.review.new_path))
                    } else {
                        error
                    }
                })?;
                moves.remove(&source.path, &current.text).await?;
            }
            // The layout as the token bound it: generated from and restored to this one snapshot.
            if let Some(layout) = &current.layout {
                let relaid =
                    parse_layout_file(layout).map_or_else(empty_layout, |file| DraftLayout { graphs: file.graphs });
                fs::mkdir_all(node_path::dirname(&new_layout)).await?;
                moves
                    .write(&new_layout, &layout_file_text(new_id, &relaid), None)
                    .await?;
                moves.remove(&old_layout, layout).await?;
            }
            let saved = self.options.host.read_config().await?;
            let recheck = self.still_written(caller.write.clone(), moves.written.clone());
            let refused = "the renamed workflow";
            activate(
                &self.options.host,
                saved.config.revision,
                generation.active_generation,
                recheck,
                refused,
            )
            .await
        }
        .await;
        match renamed {
            Ok(apply) => Ok(WorkflowRenameResult {
                renamed: true,
                apply: Some(apply),
                ..current.review
            }),
            Err(cause) => {
                let mut undo = Undo::new(self);
                for (path, text) in moves.removed.iter().rev() {
                    undo.removal(path, text).await;
                }
                for write in moves.written.iter().rev() {
                    undo.write(&write.path, &write.text, write.previous.as_deref()).await;
                }
                Err(undo.failure(cause, &RENAMING))
            }
        }
    }

    fn still_written(&self, write: Check, written: Vec<Write>) -> Check {
        let written: Vec<_> = written.into_iter().map(|file| (self.shown(&file.path), file)).collect();
        let written = Rc::new(written);
        Rc::new(move || {
            let (write, written) = (write.clone(), written.clone());
            Box::pin(async move {
                write().await?;
                for (shown, file) in &*written {
                    if if_present(read_bounded(&file.path, MAX_TEXT).await)?.as_ref() != Some(&file.text) {
                        return Err(stale(format!("{shown} changed during activation.")));
                    }
                }
                Ok(())
            })
        })
    }

    async fn rename_plan(&self, source: &WorkflowSource, workflow_id: &str, new_id: &str) -> Result<Plan> {
        let view = self.options.host.read_config().await?;
        let config = config_of(&view)?;
        let text = read_bounded(&source.path, MAX_TEXT).await?;
        let mut unchecked = Vec::new();
        let mut updates = Vec::new();
        let paths = self.workflow_files(&config.workflows).await?;
        let new_path = self.moved_to(source, workflow_id, new_id, &config.workflows)?;
        let moves = new_path != source.path;
        let mut reads = Vec::new();
        let this = node_path::resolve(&[&source.path]);
        for path in paths {
            if node_path::resolve(&[&path]) == this {
                continue;
            }
            let shown = self.shown(&path);
            let other = read_bounded(&path, MAX_TEXT).await;
            let other = other.and_then(|text| Ok((parse_workflow(&text, &path)?, text)));
            let Ok((other, other_text)) = other else {
                unchecked.push(shown);
                continue;
            };
            if other.id == workflow_id {
                return Err(invalid(format!(
                    "Another file also registers the workflow '{workflow_id}' ({shown}). Remove the duplicate by hand \
                     first."
                )));
            }
            if other.id == new_id {
                return Err(invalid(format!(
                    "A workflow with the id '{new_id}' already exists. Choose another id."
                )));
            }
            let refs = workflow_refs(&other, workflow_id);
            let named = |node: &String| format!("workflow:{}:{node}", other.id);
            unchecked.extend(refs.dynamic.iter().map(named));
            updates.extend(refs.uses.iter().map(named));
            if !refs.uses.is_empty() {
                reads.push((path, other_text));
            }
        }
        if moves && present(&new_path).await? {
            return Err(invalid(file_exists(&self.shown(&new_path))));
        }
        let settings = [
            ("workflow", &config.program.workflow),
            ("itemWorkflow", &config.program.item_workflow),
        ];
        let settings: Vec<&str> = settings
            .iter()
            .filter(|(_, value)| *value == workflow_id)
            .map(|(key, _)| *key)
            .collect();
        let mut rewritten = None;
        if !settings.is_empty() {
            let path = view.config.path;
            let text = read_bounded(&path, MAX_TEXT).await?;
            let mut document = Document::parse(&text, ParseOptions::default());
            if !document.errors.is_empty() {
                return Err(invalid("The configuration file does not parse."));
            }
            for key in settings {
                // A default the file does not write is still a reference: write the new id explicitly.
                document.set_in(&path!["program", key], new_id)?;
                updates.insert(0, format!("setting:program.{key}"));
            }
            let next = document.write()?;
            rewritten = Some(Rewrite { path, text, next });
        }
        let drafts = self.count_drafts(source, workflow_id).await?;
        // Rewrites are only worked out once nothing is unchecked; the refusal names what is.
        let mut files = Vec::new();
        if unchecked.is_empty() {
            for (path, text) in &reads {
                files.push(Rewrite {
                    path: path.clone(),
                    text: text.clone(),
                    next: rewrite_refs(text, workflow_id, new_id, &self.shown(path))?,
                });
            }
        }
        let mut document = Document::parse(&text, ParseOptions::default());
        if !document.errors.is_empty() {
            return Err(invalid("The workflow does not parse."));
        }
        document.set("id", new_id)?;
        let next = document.write()?;
        let layout = if_present(read_bounded(&self.layout_path(&source.path, workflow_id), MAX_TEXT).await)?;
        let new_layout = self.layout_path(&new_path, new_id);
        if layout.is_some() && present(&new_layout).await? {
            let shown = self.shown(&new_layout);
            return Err(invalid(format!(
                "A layout file is already at {shown}. Remove it by hand first."
            )));
        }
        let reads: Vec<_> = reads
            .iter()
            .map(|(path, text)| [self.shown(path), sha256(text)])
            .collect();
        let review_token = sha256(&js::stringify(&json!([
            workflow_id,
            new_id,
            self.shown(&source.path),
            sha256(&text),
            view.config.revision,
            reads,
            unchecked,
            drafts,
            layout.as_deref().map(sha256),
        ])));
        Ok(Plan {
            review: WorkflowRenameResult::new(
                false,
                self.shown(&source.path),
                self.shown(&new_path),
                updates,
                unchecked,
                drafts,
                review_token,
            ),
            new_path,
            text,
            next,
            files,
            config: rewritten,
            layout,
        })
    }

    /// Where the file goes: to `<newId>.yaml` only when it was named for its id and a configured pattern
    /// still registers the new path; an exact entry or a narrow glob keeps the file where it is.
    fn moved_to(
        &self,
        source: &WorkflowSource,
        workflow_id: &str,
        new_id: &str,
        patterns: &[String],
    ) -> Result<String> {
        let name = node_path::basename(&source.path);
        let ext = if name.ends_with(".yml") { ".yml" } else { ".yaml" };
        if name == format!("{workflow_id}{ext}") {
            let to = node_path::join(&[node_path::dirname(&source.path), &format!("{new_id}{ext}")]);
            if covered_by(patterns, &self.shown(&to), &self.options.base_dir)? {
                return Ok(to);
            }
        }
        Ok(source.path.clone())
    }
}
