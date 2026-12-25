//! Reviewing a draft and publishing exactly what was reviewed.

use std::rc::Rc;

use orrery_auth::method::DraftInstance;
use orrery_base::{ErrorCode, OrreryError, Result, json, node_path};
use orrery_core::util::hash::sha256;
use orrery_js::json as js;
use orrery_protocol::generated::workflow_drafts::{
    WorkflowDraftReviewWrites, WorkflowDraftReviewWritesLayout, WorkflowDraftReviewWritesTemplates,
};
use orrery_protocol::{ConfigApplyResult, WorkflowDraftPublishResult, WorkflowDraftReview};
use orrery_sys::fs;
use orrery_yaml::{Document, ParseOptions};

use super::files::{DraftsFolder, WorkflowSource, layout_file_text};
use super::target::next_workflow_version;
use super::undo::{Failed, Undo};
use super::{
    DraftCaller, DraftRevision, Drafts, MAX_TEXT, base_changed, count_errors, file_exists, instance_of,
    pending_templates, unregistered,
};
use crate::generated::workflow_drafts::DraftRecord;
use crate::refusals::{invalid, plural, stale};
use crate::source_files::{atomic_source, if_present, present, read_bounded};
use crate::{Check, activate, exclusive};

const PUBLISHING: Failed = Failed {
    what: "Publishing",
    undoing: "undo its own writes:",
    remedy: |files| format!("Put {files} right by hand before publishing again."),
};

/// Every file publish writes besides the workflow's text (#1892).
struct Planned {
    writes: WorkflowDraftReviewWrites,
    /// The templates of `writes`, each at its native path.
    template_paths: Vec<String>,
    layout_path: String,
}

/// What this attempt has written, so a failure at any later step undoes exactly that,
/// and only while the bytes on disk are still the ones it wrote: a file somebody else
/// has replaced since is theirs. The draft is kept until activation succeeds, so a
/// failed publish can be retried from it.
#[derive(Default)]
struct Written {
    file: bool,
    layout: bool,
    /// How many of the plan's templates are written.
    templates: usize,
    /// The folders this attempt made, removed again on failure while they are still empty.
    folders: Vec<String>,
}

impl Written {
    async fn make_folder(&mut self, folder: &str) -> Result<()> {
        let Some(first) = fs::mkdir_all(folder).await? else {
            return Ok(());
        };
        let first = node_path::resolve(&[&first]);
        let mut at = node_path::resolve(&[folder]);
        loop {
            self.folders.push(at.clone());
            let parent = node_path::dirname(&at).to_owned();
            if at == first || parent == at {
                return Ok(());
            }
            at = parent;
        }
    }
}

impl Drafts {
    pub(super) async fn review(&self, params: &DraftRevision, caller: &DraftCaller) -> Result<WorkflowDraftReview> {
        (caller.write)().await?;
        let source = self.editable(&params.workflow_id).await?;
        let record = self.own_draft(&source, params, caller).await?;
        let plan = self.template_plan(&record, &source).await?;
        let planned = self.publish_writes(&record, &source).await?;
        let review = prepare_review(&record, &source, &plan, planned.writes)?;
        (caller.write)().await?;
        // Writes nothing: bound to the very record the review was made from.
        caller.bound_to(Some(instance_of(&record)))?;
        Ok(review)
    }

    pub(super) async fn publish(
        &self,
        params: &DraftRevision,
        review_token: &str,
        caller: &DraftCaller,
    ) -> Result<WorkflowDraftPublishResult> {
        exclusive(&*self.options.host, async || {
            (caller.write)().await?;
            let source = self.editable(&params.workflow_id).await?;
            // Everything up to the effect boundary below only reads: a publish refused there, or before
            // it, leaves the configuration directory as it found it, folders included (#1892). The draft
            // lock alone is taken, inside the drafts folder the draft lives in, and never makes that folder.
            self.locked(&source, &params.workflow_id, DraftsFolder::Expect, async || {
                self.publish_locked(&source, params, review_token, caller).await
            })
            .await
        })
        .await
    }

    async fn publish_locked(
        &self,
        source: &WorkflowSource,
        params: &DraftRevision,
        review_token: &str,
        caller: &DraftCaller,
    ) -> Result<WorkflowDraftPublishResult> {
        let record = self.own_draft(source, params, caller).await?;
        let plan = self.template_plan(&record, source).await?;
        let planned = self.publish_writes(&record, source).await?;
        let review = prepare_review(&record, source, &plan, planned.writes.clone())?;
        if review.review_token != review_token {
            return Err(stale(
                "The draft, the workflow or the templates it brings changed after review. Review the new diff before \
                 publishing.",
            ));
        }
        let errors = count_errors(&self.issues(&review.text, &params.workflow_id, pending_templates(&record))?);
        if errors > 0 {
            let errors = plural(errors, "validation error");
            return Err(invalid(format!("Fix {errors} before publishing.")));
        }
        let config = self.options.host.read_config().await?;
        let Some(generation) = config.generation else {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "Publishing needs configuration generations.",
            ));
        };
        if let Some(reason) = unregistered(source) {
            return Err(invalid(reason));
        }
        // Every path publish writes was verified inside the configuration directory, reached
        // without a symlink, by `publish_writes`, which only reads. A new workflow's folder may not
        // exist yet: it is made after the effect boundary, and verified again once it is.
        if source.created.is_none() || present(node_path::dirname(&source.path)).await? {
            self.writable(&source.path).await?;
        }
        (caller.write)().await?;

        // The effect boundary (#1892): nothing is awaited between this check and the first change
        // to the filesystem, a folder included. A coordinator's publish is refused here unless this
        // is still the draft and the review the person approved, it would write exactly the files
        // they were shown, and they may still make it; then nothing is written, and nothing made.
        caller.bound_to(Some(DraftInstance {
            review_token: Some(review.review_token.clone()),
            writes: Some(js::to_value(&planned.writes)),
            ..instance_of(&record)
        }))?;
        let mut written = Written::default();
        let active = (config.config.revision, generation.active_generation);
        let published = self
            .write_and_activate(source, &review, &planned, active, caller, &mut written)
            .await;
        let apply = match published {
            Ok(apply) => apply,
            Err(cause) => return Err(self.restore(source, &review, &planned, written, cause).await),
        };
        // The workflow is live. A draft that could not be removed is one the person can discard.
        let _ = fs::unlink(self.draft_path(source, &record)).await;
        Ok(WorkflowDraftPublishResult {
            workflow_id: params.workflow_id.clone(),
            version: review.next_version,
            apply,
        })
    }

    async fn write_and_activate(
        &self,
        source: &WorkflowSource,
        review: &WorkflowDraftReview,
        planned: &Planned,
        (revision, generation): (String, String),
        caller: &DraftCaller,
        written: &mut Written,
    ) -> Result<ConfigApplyResult> {
        if source.created.is_some() {
            written.make_folder(node_path::dirname(&source.path)).await?;
            self.writable(&source.path).await?;
        }
        // A new workflow is an exclusive create: a file that appeared at its path is never replaced.
        atomic_source(&source.path, &review.text, source.created.is_some())
            .await
            .map_err(|error| match &source.created {
                Some(created) if error.is_errno("EEXIST") => invalid(file_exists(&created.path)),
                _ => error,
            })?;
        written.file = true;
        for (template, path) in planned.writes.templates.iter().zip(&planned.template_paths) {
            written.make_folder(node_path::dirname(path)).await?;
            self.writable(path).await?;
            // Exclusive: one that appeared since review is somebody's. It is never overwritten,
            // and publish stops for a new review rather than keep it on a plan nobody saw.
            atomic_source(path, &template.text, true).await.map_err(|error| {
                if error.is_errno("EEXIST") {
                    stale(format!(
                        "The template '{}' appeared at {} after review. Review the workflow again.",
                        template.id, template.path
                    ))
                } else {
                    error
                }
            })?;
            written.templates += 1;
        }
        let layout = &planned.writes.layout;
        written.make_folder(node_path::dirname(&planned.layout_path)).await?;
        atomic_source(&planned.layout_path, &layout.after, layout.before.is_none()).await?;
        written.layout = true;
        let recheck: Check = {
            let (write, path, reviewed) = (caller.write.clone(), source.path.clone(), sha256(&review.text));
            Rc::new(move || {
                let (write, path, reviewed) = (write.clone(), path.clone(), reviewed.clone());
                Box::pin(async move {
                    write().await?;
                    if sha256(&read_bounded(&path, MAX_TEXT).await?) == reviewed {
                        Ok(())
                    } else {
                        Err(stale("The workflow file changed during publication."))
                    }
                })
            })
        };
        activate(
            &self.options.host,
            revision,
            generation,
            recheck,
            "the published workflow",
        )
        .await
    }

    async fn restore(
        &self,
        source: &WorkflowSource,
        review: &WorkflowDraftReview,
        planned: &Planned,
        written: Written,
        cause: OrreryError,
    ) -> OrreryError {
        let mut undo = Undo::new(self);
        let templates = planned.writes.templates.iter().zip(&planned.template_paths);
        for (template, path) in templates.take(written.templates) {
            undo.write(path, &template.text, None).await;
        }
        if written.file {
            let previous = source.created.is_none().then_some(source.text.as_str());
            undo.write(&source.path, &review.text, previous).await;
        }
        if written.layout {
            let layout = &planned.writes.layout;
            undo.write(&planned.layout_path, &layout.after, layout.before.as_deref())
                .await;
        }
        // Deepest first; a folder somebody else has put a file in since is theirs, and stays.
        let mut folders = written.folders;
        folders.sort_by_key(|folder| std::cmp::Reverse(folder.len()));
        for folder in folders {
            let _ = fs::rmdir(folder).await;
        }
        undo.failure(cause, &PUBLISHING)
    }

    /// What a starter's publish will do with each template (#1377), bound into the review token:
    /// its path, whether it is written or kept, and the bytes concerned - the text to write, or
    /// the file already there. A template that appears, changes or goes between review and
    /// publish changes the plan, so publish asks for a new review instead of quietly doing
    /// something other than what was reviewed.
    async fn template_plan(&self, record: &DraftRecord, source: &WorkflowSource) -> Result<Vec<[String; 4]>> {
        let created = source.created.as_ref();
        let rows = created
            .and_then(|created| created.templates.as_deref())
            .unwrap_or_default();
        let mut plan = Vec::new();
        for template in record.templates.iter().flatten() {
            let (id, relative) = (&template.id, &template.path);
            let mut add = |fate: &str, bytes: String| {
                plan.push([id.clone(), relative.clone(), fate.to_owned(), bytes]);
            };
            if rows.iter().find(|row| row.id == *id).is_some_and(|row| !row.kept) {
                add("write", sha256(template.text.as_deref().unwrap_or_default()));
                continue;
            }
            // A kept template's bytes are read only once its path has passed the same containment
            // as a written one, and bytes that cannot be verified refuse the review outright.
            let path = self.native(relative);
            self.contained(&path, &format!("The template '{id}'")).await?;
            let there = if_present(read_bounded(&path, MAX_TEXT).await).map_err(|error| {
                if error.is_orrery() {
                    invalid(format!(
                        "The template '{id}' at {relative} cannot be verified: it is not a bounded regular file."
                    ))
                } else {
                    error
                }
            })?;
            if let Some(there) = there {
                add("keep", sha256(&there));
                continue;
            }
            // No file at its path: kept because the active catalog registers that id elsewhere.
            // The catalog's own revision is its generation, which changes whenever it does.
            let Some(generation) = self.options.host.read_config().await?.generation else {
                return Err(invalid(format!(
                    "The template '{id}' cannot be verified: there is no active configuration generation."
                )));
            };
            add("keep", format!("registered@{}", generation.active_generation));
        }
        Ok(plan)
    }

    /// Every file publish writes besides the workflow's text (#1892), as it would write it now: a
    /// starter's templates still to write (every one not kept, and not since appeared - a template
    /// already in the workspace is never overwritten) and the layout sidecar, with the bytes there now.
    /// Only reads: each path, the workflow file's included, is verified inside the configuration
    /// directory, reached without a symlink, though it may not exist yet. Review shows it and binds it
    /// into the token; publish writes exactly it.
    async fn publish_writes(&self, record: &DraftRecord, source: &WorkflowSource) -> Result<Planned> {
        let created = source.created.as_ref();
        let rows = created
            .and_then(|created| created.templates.as_deref())
            .unwrap_or_default();
        let mut templates = Vec::new();
        let mut template_paths = Vec::new();
        for template in record.templates.iter().flatten() {
            let to_write = rows
                .iter()
                .find(|row| row.id == template.id)
                .is_some_and(|row| !row.kept);
            if let Some(text) = template.text.as_ref().filter(|_| to_write) {
                let path = self.native(&template.path);
                templates.push(WorkflowDraftReviewWritesTemplates {
                    id: template.id.clone(),
                    path: self.shown(&path),
                    text: text.clone(),
                });
                template_paths.push(path);
            }
        }
        let layout_path = self.layout_path(&source.path, &record.workflow_id);
        self.contained(&source.path, "The workflow").await?;
        self.contained(&layout_path, "The workflow's layout file").await?;
        for path in &template_paths {
            self.contained(path, "A starter's template").await?;
        }
        let layout = WorkflowDraftReviewWritesLayout {
            path: self.shown(&layout_path),
            before: if_present(read_bounded(&layout_path, MAX_TEXT).await)?,
            after: layout_file_text(&record.workflow_id, &record.layout),
        };
        Ok(Planned {
            writes: WorkflowDraftReviewWrites {
                path: self.shown(&source.path),
                templates,
                layout,
            },
            template_paths,
            layout_path,
        })
    }
}

fn prepare_review(
    record: &DraftRecord,
    source: &WorkflowSource,
    plan: &[[String; 4]],
    writes: WorkflowDraftReviewWrites,
) -> Result<WorkflowDraftReview> {
    if source.revision != record.base.revision {
        return Err(stale(base_changed(source)));
    }
    let next_version = next_workflow_version(&record.base.version);
    let mut document = Document::parse(&record.text, ParseOptions::default());
    if !document.errors.is_empty() {
        return Err(invalid("The draft's YAML does not parse."));
    }
    document.set("version", next_version.as_str())?;
    let text = document.write()?;
    let mut bound = vec![
        json!(record.workflow_id),
        json!(record.revision),
        json!(record.base.revision),
        json!(sha256(&text)),
    ];
    if !plan.is_empty() {
        bound.push(json!(plan));
    }
    // Where each file goes, and the layout sidecar's bytes now and as publish writes them (#1892).
    let templates = writes.templates.iter();
    let templates: Vec<_> = templates
        .map(|t| [&t.id, &t.path, &sha256(&t.text)].map(String::clone))
        .collect();
    bound.push(json!([
        writes.path,
        templates,
        writes.layout.path,
        writes.layout.before.as_deref().map(sha256),
        sha256(&writes.layout.after),
    ]));
    Ok(WorkflowDraftReview {
        writes: Some(writes),
        ..WorkflowDraftReview::new(
            record.revision,
            record.base.version.clone(),
            next_version,
            source.text.clone(),
            text,
            sha256(&js::stringify(&bound)),
        )
    })
}
