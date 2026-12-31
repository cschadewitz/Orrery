//! Workflow drafts (#180): the daemon half of the visual workflow editor (#181, #182).
//!
//! **A draft is a file beside the workflow, never the workflow.** Opening the editor copies
//! the workflow's YAML into `<workflow dir>/.drafts/<id>@<owner>.json`, with the base it was
//! taken from, the layout, and an undo history; every edit lands there. The live file changes
//! only on an explicit, reviewed publish. `.drafts/` and `.layout/` are dot directories, which
//! the configured `workflows/**` globs never descend into, so neither is ever loaded as a
//! workflow.
//!
//! **Every edit goes through the comment-preserving YAML document.** Operations are semantic
//! (add a node, connect two, rename one) and each is applied to the YAML [`Document`] with
//! `set_in`, `delete_in` and the collections' own methods - the same representation
//! `config_model` and template assignment edit - so comments, key order, quoting and blank
//! lines survive, and a published change diffs exactly like the hand edit it stands for.
//!
//! **Layout is separate metadata.** A dragged node's position is a `place` operation on the
//! draft's layout record, never a field in the workflow: a drag cannot show in a workflow diff,
//! and a node nobody pinned is drawn by the client's automatic layout. Publishing writes the
//! layout to `<workflow dir>/.layout/<id>.json`.
//!
//! **One draft per workflow, owned by whoever opened it.** Another principal sees it read-only
//! rather than starting a competing one (docs/design/70-workflow-editing.md). Every mutation
//! names the revision it was made against, under a per-workflow lock, so two windows cannot
//! overwrite each other; publish names the review it confirmed and runs under the
//! configuration writer lock, re-checking the base file, then activates a generation exactly
//! as `templates.publish` does. A refused activation restores the previous file.

use std::collections::BTreeSet;
use std::rc::Rc;

use orrery_auth::method::{DraftCheck, DraftInstance};
use orrery_base::{Clock, Json, LocalBoxFuture, Result, finish, node_path};
use orrery_core::template::parse_prompt_template;
use orrery_core::workflow::parse_workflow;
use orrery_js::{json as js, string};
use orrery_model::{OrreryConfig, WorkflowDefinition};
use orrery_protocol::generated::workflow_drafts::{
    DraftIssueSeverity, NewWorkflowDraftSummaryOwner, StarterTemplate, WORKFLOW_CREATE_SOURCES, WorkflowDraftViewBase,
    WorkflowDraftViewOwner,
};
use orrery_protocol::{
    DraftIssue, DraftLayout, DraftOperation, NewWorkflowDraftSummary, WorkflowCreateSource, WorkflowDeleteParams,
    WorkflowDeleteResult, WorkflowDraftCreateParams, WorkflowDraftGetResult, WorkflowDraftListNewResult,
    WorkflowDraftPublishResult, WorkflowDraftReview, WorkflowDraftView, WorkflowRenameParams, WorkflowRenameResult,
};
use orrery_sys::fs;
use orrery_yaml::{Document, ParseOptions};

use crate::generated::workflow_drafts::{
    DRAFT_RECORD_SCHEMA, DraftRecord, DraftRecordBase, DraftRecordCreated, DraftRecordTemplates, Snapshot,
};
use crate::refusals::{invalid, plural, stale};
use crate::source_files::{MAX_TEXT, names_in, present, read_bounded};
use crate::{Check, ConfigHost, config_of};

mod delete;
mod files;
pub mod findings;
pub mod operations;
mod preserving;
mod publish;
pub mod references;
mod rename;
pub mod target;
mod undo;

use files::{DraftsFolder, Located, WorkflowSource, empty_layout};
use findings::{is_custom_type, validate_draft};
use operations::apply_operations;
use target::{TEMPLATE_KIND, WORKFLOW_KIND, blank_workflow, copy_workflow, covered_by, create_target, workflow_text};

/// Reads the graph a one-off run recorded, once a create needs it.
pub type Recorded = LocalBoxFuture<'static, Result<WorkflowDefinition>>;

/// Undo steps kept per draft, and the most bytes of history the draft file carries.
const MAX_HISTORY: usize = 100;
const MAX_HISTORY_BYTES: usize = 4 * 1024 * 1024;
/// The most UTF-8 bytes one serialized draft file may hold: what the draft readers accept. A
/// write over it is refused, so no draft is ever saved that cannot be opened again.
const MAX_DRAFT_BYTES: usize = MAX_HISTORY_BYTES * 2;
/// A never-published draft's base: no file, no text, a version publish counts up from to 1.
const NEW_BASE_VERSION: &str = "0";
/// `sha256("")`
const NEW_BASE_REVISION: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

const UNVALIDATED: &str =
    "Orrery has no active configuration to check this draft against. It can be published once one is active.";

pub struct WorkflowDraftOptions {
    pub base_dir: String,
    pub host: Rc<dyn ConfigHost>,
    pub clock: Rc<dyn Clock>,
}

/// Who is asking, and the two authority checks the guard hands every configuration method.
#[derive(Clone)]
pub struct DraftCaller {
    pub principal_id: String,
    pub read: Check,
    pub write: Check,
    /// Set only for a coordinator call covered by a draft's approval (#1891): asked synchronously at
    /// the effect boundary, inside the draft's lock and after the last await before the write (or,
    /// for a call that writes nothing, with the very record its answer is made from), with the
    /// caller's draft as it is then, or `None` when there is none. It fails to refuse, and then
    /// nothing is written. Create and open never make a draft under it: with no draft there is
    /// nothing it covers. A coordinator's approved publish (#1892) carries one too, asked before the
    /// first filesystem change (a folder included) with the review publish made in the lock
    /// (`review_token`) and the files it is about to write (`writes`).
    pub instance: Option<DraftCheck>,
}

impl DraftCaller {
    /// Asks the approval that covers this call, if one does, whether it covers this draft.
    fn bound_to(&self, draft: Option<DraftInstance>) -> Result<()> {
        match &self.instance {
            Some(check) => check(draft.as_ref()),
            None => Ok(()),
        }
    }
}

/// A revision of one workflow's draft: the params of every draft method that changes one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftRevision {
    pub workflow_id: String,
    pub expected_revision: i64,
}

/// Asked synchronously, the last thing before a dry run is made.
pub type Bind = Rc<dyn Fn() -> Result<()>>;

/// Makes the simulation inside the source's own critical section (the draft's lock).
pub type Create = Box<dyn FnOnce(Bind) -> LocalBoxFuture<'static, Result<()>>>;
pub type Admit = Rc<dyn Fn(Create) -> LocalBoxFuture<'static, Result<()>>>;

/// What a dry run of a draft is made from.
#[derive(Clone)]
pub struct DryRunSource {
    pub definition: WorkflowDefinition,
    pub revision: i64,
    pub instance: DraftInstance,
    pub admit: Admit,
}

pub struct WorkflowDraftService {
    drafts: Rc<Drafts>,
}

/// The service's insides, which outlive a caller that stops waiting.
struct Drafts {
    options: WorkflowDraftOptions,
}

/// What an edit, an undo or a redo leaves.
struct Change {
    current: Snapshot,
    past: Vec<Snapshot>,
    future: Vec<Snapshot>,
}

impl WorkflowDraftService {
    pub fn new(options: WorkflowDraftOptions) -> Self {
        Self {
            drafts: Rc::new(Drafts { options }),
        }
    }

    pub async fn get(&self, workflow_id: String, caller: DraftCaller) -> Result<WorkflowDraftGetResult> {
        self.drafts.get(&workflow_id, &caller).await
    }

    /// The caller's draft, created from the live file if there is none; somebody else's, read-only.
    pub async fn open(&self, workflow_id: String, caller: DraftCaller) -> Result<WorkflowDraftView> {
        let drafts = self.drafts.clone();
        finish(async move { drafts.open(&workflow_id, &caller).await }).await
    }

    pub async fn apply(
        &self,
        params: DraftRevision,
        ops: Vec<DraftOperation>,
        caller: DraftCaller,
    ) -> Result<WorkflowDraftView> {
        let workflow_id = params.workflow_id.clone();
        self.mutate(params, caller, move |record| {
            let next = apply_operations(&record.text, &record.layout, &ops, &workflow_id)?;
            // A pin moved from 0 to -0.3 stays where it is. In TypeScript `-0` is another place than `0`,
            // and an undo step that changes nothing is kept for it.
            if next.text == record.text && next.layout == record.layout {
                return Ok(None);
            }
            Ok(Some(Change {
                current: next,
                past: trim_history(with(&record.past, snapshot_of(record))),
                future: Vec::new(),
            }))
        })
        .await
    }

    pub async fn undo(&self, params: DraftRevision, caller: DraftCaller) -> Result<WorkflowDraftView> {
        self.mutate(params, caller, |record| {
            let Some((previous, past)) = record.past.split_last() else {
                return Err(invalid("There is nothing to undo."));
            };
            Ok(Some(Change {
                current: previous.clone(),
                past: past.to_vec(),
                future: trim_history(with(&record.future, snapshot_of(record))),
            }))
        })
        .await
    }

    pub async fn redo(&self, params: DraftRevision, caller: DraftCaller) -> Result<WorkflowDraftView> {
        self.mutate(params, caller, |record| {
            let Some((following, future)) = record.future.split_last() else {
                return Err(invalid("There is nothing to redo."));
            };
            Ok(Some(Change {
                current: following.clone(),
                past: trim_history(with(&record.past, snapshot_of(record))),
                future: future.to_vec(),
            }))
        })
        .await
    }

    async fn mutate(
        &self,
        params: DraftRevision,
        caller: DraftCaller,
        change: impl FnOnce(&DraftRecord) -> Result<Option<Change>> + 'static,
    ) -> Result<WorkflowDraftView> {
        let drafts = self.drafts.clone();
        finish(async move { drafts.mutate(&params, &caller, change).await }).await
    }

    /// The exact definition this revision of the caller's own draft describes, for a dry run (#183).
    /// Refused while validation finds an error, as publish is; nothing is written.
    ///
    /// `admit` makes the run from it under the draft's lock (#1891 review): it reads the caller's draft
    /// again there and refuses, before `create` is called, unless it is still at this revision with
    /// these exact bytes. Then `create` is handed `bind`, which asks a covered call's check with the
    /// draft as it is now; `create` asks it after its last await before the run is made. Every draft
    /// writer takes the same lock, so nothing can replace or edit the draft until the run exists.
    /// Nothing `create` does may take a draft lock.
    pub async fn dry_run_source(&self, params: DraftRevision, caller: DraftCaller) -> Result<DryRunSource> {
        let drafts = self.drafts.clone();
        finish(async move { drafts.dry_run_source(params, caller).await }).await
    }

    /// The exact bytes publish would write, and the token that binds a publish to them.
    pub async fn review(&self, params: DraftRevision, caller: DraftCaller) -> Result<WorkflowDraftReview> {
        self.drafts.review(&params, &caller).await
    }

    pub async fn publish(
        &self,
        params: DraftRevision,
        review_token: String,
        caller: DraftCaller,
    ) -> Result<WorkflowDraftPublishResult> {
        let drafts = self.drafts.clone();
        finish(async move { drafts.publish(&params, &review_token, &caller).await }).await
    }

    pub async fn discard(&self, params: DraftRevision, caller: DraftCaller) -> Result<()> {
        let drafts = self.drafts.clone();
        finish(async move { drafts.discard(&params, &caller).await }).await
    }

    /// Delete a published workflow's file and its layout sidecar, then activate a generation
    /// without it (#1378). `validate_only` is the review. Refused, with the uses named, while the
    /// program settings or a step in another workflow refer to it, while a configured workflow
    /// cannot be parsed to check, while any unpublished draft of it exists, or while another file
    /// registers the same id: a delete never leaves a reference dangling and never rewrites one.
    /// Past runs keep reading the definition their store recorded when they started (#330).
    pub async fn delete_workflow(
        &self,
        params: WorkflowDeleteParams,
        caller: DraftCaller,
    ) -> Result<WorkflowDeleteResult> {
        let drafts = self.drafts.clone();
        finish(async move { drafts.delete_workflow(&params, &caller).await }).await
    }

    /// Rename a published workflow's id (#1378), rewriting every reference to it in the same
    /// reviewed change: the program settings in the configuration file, and each step in another
    /// workflow that runs it by name, which is published at its next version. The file moves to
    /// `<newId>.yaml` beside it when it was named for its id, with its layout. `validate_only` is the
    /// review; the rename names its `review_token`, which binds every file read or written. Refused
    /// while a reference cannot be checked or rewritten, while any draft of it exists, or while the
    /// new id or path is taken. Every file is put back if activation refuses the result.
    pub async fn rename_workflow(
        &self,
        params: WorkflowRenameParams,
        caller: DraftCaller,
    ) -> Result<WorkflowRenameResult> {
        let drafts = self.drafts.clone();
        finish(async move { drafts.rename_workflow(&params, &caller).await }).await
    }

    /// A draft of a workflow that does not exist yet (#1373): blank (start, one agent step, end), or a
    /// copy of a registered workflow, a starter or a one-off run's graph (`recorded` reads it, #2446)
    /// under the new id and name. Its base is empty, so it is dirty from the start; publish creates the file with an exclusive create. Refused when the id is taken
    /// by a registered workflow, by another never-published draft, or by a file at the target.
    pub async fn create(
        &self,
        params: WorkflowDraftCreateParams,
        caller: DraftCaller,
        recorded: Option<Recorded>,
    ) -> Result<WorkflowDraftView> {
        let drafts = self.drafts.clone();
        finish(async move { drafts.create(&params, &caller, recorded).await }).await
    }

    /// Where a new workflow goes, and every never-published draft, for the Workflows list.
    pub async fn list_new(&self, caller: DraftCaller) -> Result<WorkflowDraftListNewResult> {
        self.drafts.list_new(&caller).await
    }
}

impl Drafts {
    async fn get(&self, workflow_id: &str, caller: &DraftCaller) -> Result<WorkflowDraftGetResult> {
        (caller.read)().await?;
        let Located { source, reason } = self.locate(workflow_id).await?;
        let read_only = async |reason| {
            (caller.read)().await?;
            Ok(WorkflowDraftGetResult {
                reason,
                ..WorkflowDraftGetResult::new(empty_layout(), false)
            })
        };
        let Some(source) = source else {
            return read_only(reason).await;
        };
        let linked = self.linked_folder(&source.path).await?;
        // A new workflow's draft lives elsewhere, so it is still shown; its publish refuses the link.
        if linked.is_some() && source.created.is_none() {
            return read_only(linked).await;
        }
        let layout = match linked {
            None => self.published_layout(&source.path, workflow_id).await?,
            Some(_) => empty_layout(),
        };
        let record = self.find_draft(&source, workflow_id).await?;
        let draft = record.map(|record| self.view(&record, &source, &caller.principal_id));
        let draft = draft.transpose()?;
        (caller.read)().await?;
        Ok(WorkflowDraftGetResult {
            draft,
            editable: reason.is_none(),
            reason,
            layout,
        })
    }

    async fn open(&self, workflow_id: &str, caller: &DraftCaller) -> Result<WorkflowDraftView> {
        (caller.write)().await?;
        let source = self.editable(workflow_id).await?;
        self.locked(&source, workflow_id, DraftsFolder::Make, async || {
            let existing = self.find_draft(&source, workflow_id).await?;
            // A covered open answers only with the draft its approval covers, and never makes one.
            caller.bound_to(existing.as_ref().map(instance_of))?;
            if let Some(existing) = existing {
                return self.view(&existing, &source, &caller.principal_id);
            }
            // A new workflow's draft is made by create; with it gone there is nothing to open.
            if source.created.is_some() {
                return Err(stale("This draft no longer exists. Create the workflow again."));
            }
            let now = self.options.clock.iso_now();
            let layout = self.published_layout(&source.path, workflow_id).await?;
            let base = DraftRecordBase {
                version: source.version.clone(),
                revision: source.revision.clone(),
                text: source.text.clone(),
                layout: layout.clone(),
            };
            let record = new_record(workflow_id, caller, now, base, source.text.clone(), layout);
            (caller.write)().await?;
            self.write_draft(&source, &record, true).await?;
            self.view(&record, &source, &caller.principal_id)
        })
        .await
    }

    async fn mutate(
        &self,
        params: &DraftRevision,
        caller: &DraftCaller,
        change: impl FnOnce(&DraftRecord) -> Result<Option<Change>>,
    ) -> Result<WorkflowDraftView> {
        (caller.write)().await?;
        let source = self.editable(&params.workflow_id).await?;
        self.locked(&source, &params.workflow_id, DraftsFolder::Make, async || {
            let record = self.own_draft(&source, params, caller).await?;
            let Some(next) = change(&record)? else {
                caller.bound_to(Some(instance_of(&record)))?;
                return self.view(&record, &source, &caller.principal_id);
            };
            let bound = instance_of(&record);
            let updated = DraftRecord {
                text: next.current.text,
                layout: next.current.layout,
                past: next.past,
                future: next.future,
                revision: record.revision + 1,
                updated_at: self.options.clock.iso_now(),
                ..record
            };
            (caller.write)().await?;
            // The effect boundary: nothing is awaited between this check and the write.
            caller.bound_to(Some(bound))?;
            self.write_draft(&source, &updated, false).await?;
            self.view(&updated, &source, &caller.principal_id)
        })
        .await
    }

    /// The caller's own draft at the revision they named, or a refusal that says which it is not.
    async fn own_draft(
        &self,
        source: &WorkflowSource,
        params: &DraftRevision,
        caller: &DraftCaller,
    ) -> Result<DraftRecord> {
        let record = self.find_draft(source, &params.workflow_id).await?;
        let record = record.ok_or_else(|| stale("This draft no longer exists. Open the workflow again."))?;
        if record.owner != caller.principal_id {
            return Err(invalid(
                "This draft belongs to someone else. It can be read here, not changed.",
            ));
        }
        if record.revision != params.expected_revision {
            return Err(stale(
                "The draft changed in another window. Reload it before editing again.",
            ));
        }
        Ok(record)
    }

    async fn dry_run_source(self: Rc<Self>, params: DraftRevision, caller: DraftCaller) -> Result<DryRunSource> {
        (caller.write)().await?;
        let source = self.editable(&params.workflow_id).await?;
        let record = self
            .locked(&source, &params.workflow_id, DraftsFolder::Make, async || {
                let own = self.own_draft(&source, &params, &caller).await?;
                caller.bound_to(Some(instance_of(&own)))?;
                Ok(own)
            })
            .await?;
        let errors = count_errors(&self.issues(&record.text, &record.workflow_id, pending_templates(&record))?);
        if errors > 0 {
            let errors = plural(errors, "validation error");
            return Err(invalid(format!("{errors} to fix before a dry run.")));
        }
        let name = format!("{} (draft revision {})", params.workflow_id, record.revision);
        let definition = parse_workflow(&record.text, &name)?;
        if definition.id != params.workflow_id {
            return Err(invalid("The draft's id is not the workflow's."));
        }
        let (revision, instance) = (record.revision, instance_of(&record));
        let bound = Rc::new((self, source, params, caller, record));
        let admit: Admit = Rc::new(move |create| {
            let bound = bound.clone();
            Box::pin(finish(async move {
                let (drafts, source, params, caller, record) = &*bound;
                drafts
                    .locked(source, &params.workflow_id, DraftsFolder::Make, async || {
                        let live = drafts.own_draft(source, params, caller).await?;
                        let (caller, instance) = (caller.clone(), instance_of(&live));
                        let bind: Bind = Rc::new(move || caller.bound_to(Some(instance.clone())));
                        // A covered call hears first whether this is still the approved draft at all.
                        bind()?;
                        if live.created_at != record.created_at || live.text != record.text {
                            return Err(stale(
                                "The draft changed after the dry run read it. Reload it and run it again.",
                            ));
                        }
                        create(bind).await
                    })
                    .await
            }))
        });
        Ok(DryRunSource {
            definition,
            revision,
            instance,
            admit,
        })
    }

    async fn discard(&self, params: &DraftRevision, caller: &DraftCaller) -> Result<()> {
        (caller.write)().await?;
        let source = self.editable(&params.workflow_id).await?;
        self.locked(&source, &params.workflow_id, DraftsFolder::Make, async || {
            let record = self.own_draft(&source, params, caller).await?;
            (caller.write)().await?;
            caller.bound_to(Some(instance_of(&record)))?;
            Ok(fs::unlink(self.draft_path(&source, &record)).await?)
        })
        .await
    }

    async fn create(
        &self,
        params: &WorkflowDraftCreateParams,
        caller: &DraftCaller,
        recorded: Option<Recorded>,
    ) -> Result<WorkflowDraftView> {
        (caller.write)().await?;
        let workflow_id = &params.workflow_id;
        let config = config_of(&self.options.host.read_config().await?)?;
        let target = create_target(&config.workflows, &self.options.base_dir, WORKFLOW_KIND)?.map_err(invalid)?;
        let registered = self.scan(&config.workflows).await?;
        if registered.iter().any(|file| file.id == *workflow_id) {
            return Err(invalid(format!(
                "A workflow with the id '{workflow_id}' already exists. Choose another id."
            )));
        }
        let mut layout = empty_layout();
        let mut templates = None;
        let text = match &params.from {
            Some(WorkflowCreateSource::Starter(starter)) => {
                let text = copy_workflow(&starter.text, workflow_id, &params.name)?;
                templates = Some(self.starter_templates(&starter.templates, &config).await?);
                text
            }
            Some(WorkflowCreateSource::Workflow(from)) => {
                let copied = self.locate(&from.workflow_id).await?.source;
                let Some(copied) = copied.filter(|copied| copied.created.is_none()) else {
                    let message = format!("There is no workflow '{}' to copy.", from.workflow_id);
                    return Err(invalid(message));
                };
                let text = copy_workflow(&copied.text, workflow_id, &params.name)?;
                layout = self.published_layout(&copied.path, &from.workflow_id).await?;
                text
            }
            Some(WorkflowCreateSource::Run(_)) => {
                let Some(recorded) = recorded else {
                    return Err(invalid("There is no recorded run to copy here."));
                };
                workflow_text(&recorded.await?, workflow_id, &params.name)?
            }
            Some(WorkflowCreateSource::Blank(_)) | None => {
                let agent = config.agents.first().map(|agent| agent.id.as_str());
                blank_workflow(workflow_id, &params.name, agent)
            }
        };
        if string::len(&text) > MAX_TEXT {
            return Err(invalid("The workflow would exceed the editing bound."));
        }
        let path = node_path::posix::join(&[&target.folder, &format!("{workflow_id}.yaml")]);
        let source = self.new_source(&path, &config, templates.as_deref()).await?;
        if source.revision != NEW_BASE_REVISION {
            return Err(invalid(file_exists(&path)));
        }
        self.locked(&source, workflow_id, DraftsFolder::Make, async || {
            let existing = self.find_draft(&source, workflow_id).await?;
            // A covered create never makes a draft: with one there it is refused below, as for anyone.
            caller.bound_to(existing.as_ref().map(instance_of))?;
            if let Some(existing) = existing {
                return Err(invalid(if existing.owner == caller.principal_id {
                    format!("You already have a new workflow '{workflow_id}' in draft. Open it, or choose another id.")
                } else {
                    format!("Someone else is already drafting a new workflow '{workflow_id}'. Choose another id.")
                }));
            }
            let base = DraftRecordBase {
                version: NEW_BASE_VERSION.to_owned(),
                revision: NEW_BASE_REVISION.to_owned(),
                text: String::new(),
                layout: empty_layout(),
            };
            let now = self.options.clock.iso_now();
            let record = DraftRecord {
                created: Some(DraftRecordCreated { path }),
                templates,
                ..new_record(workflow_id, caller, now, base, text, layout)
            };
            (caller.write)().await?;
            self.write_draft(&source, &record, true).await?;
            self.view(&record, &source, &caller.principal_id)
        })
        .await
    }

    /// A starter's templates (#1377), each checked to parse with the id it is sent under, placed
    /// in the templates folder, and marked kept - no text - when the workspace already has it,
    /// as a file at that path or a registered template with that id.
    async fn starter_templates(
        &self,
        sent: &[StarterTemplate],
        config: &OrreryConfig,
    ) -> Result<Vec<DraftRecordTemplates>> {
        let Ok(target) = create_target(&config.templates, &self.options.base_dir, TEMPLATE_KIND)? else {
            return Err(invalid("Templates from a managed release are read-only here."));
        };
        let registered = self
            .options
            .host
            .validation_context()
            .and_then(|context| context.has_template);
        let mut out: Vec<DraftRecordTemplates> = Vec::with_capacity(sent.len());
        for StarterTemplate { id, text } in sent {
            if out.iter().any(|template| template.id == *id) {
                return Err(invalid(format!("The starter sends the template '{id}' twice.")));
            }
            let Ok(parsed) = parse_prompt_template(text, Some(id)) else {
                return Err(invalid(format!("The starter's template '{id}' does not parse.")));
            };
            if parsed.id != *id {
                let message = format!("The starter's template '{id}' names itself '{}'.", parsed.id);
                return Err(invalid(message));
            }
            if string::len(text) > MAX_TEXT {
                return Err(invalid(format!("The starter's template '{id}' is too large.")));
            }
            let path = node_path::posix::join(&[&target.folder, &format!("{id}.md")]);
            let kept =
                registered.as_ref().is_some_and(|registered| registered(id)) || present(&self.native(&path)).await?;
            out.push(DraftRecordTemplates {
                text: (!kept).then(|| text.clone()),
                ..DraftRecordTemplates::new(id.clone(), path)
            });
        }
        Ok(out)
    }

    async fn list_new(&self, caller: &DraftCaller) -> Result<WorkflowDraftListNewResult> {
        (caller.read)().await?;
        let config = config_of(&self.options.host.read_config().await?)?;
        let target = create_target(&config.workflows, &self.options.base_dir, WORKFLOW_KIND)?;
        let dir = self.verified_drafts(&self.new_home()).await?;
        let mut names = names_in(&dir).await?;
        names.retain(|name| name.ends_with(".json"));
        names.sort_by(|a, b| string::compare(a, b));
        let mut drafts = Vec::new();
        for name in names {
            let text = read_bounded(&node_path::join(&[&dir, &name]), MAX_DRAFT_BYTES).await;
            let value = text.ok().and_then(|text| js::parse(&text).ok());
            let Some(record) = value.and_then(|value| DRAFT_RECORD_SCHEMA.read::<DraftRecord>(&value).ok()) else {
                continue;
            };
            let Some(created) = record.created else { continue };
            let name = to_document(&record.text)?.and_then(|document| Some(document.get("name")?.as_str()?.to_owned()));
            drafts.push(NewWorkflowDraftSummary {
                name: name.unwrap_or_else(|| record.workflow_id.clone()),
                covered: covered_by(&config.workflows, &created.path, &self.options.base_dir)?,
                owner: NewWorkflowDraftSummaryOwner {
                    you: record.owner == caller.principal_id,
                    principal_id: record.owner,
                },
                workflow_id: record.workflow_id,
                path: created.path,
                updated_at: record.updated_at,
            });
        }
        (caller.read)().await?;
        let (target, reason) = match target {
            Ok(target) => (Some(target), None),
            Err(reason) => (None, Some(reason.to_owned())),
        };
        Ok(WorkflowDraftListNewResult {
            target,
            reason,
            drafts,
            sources: Some(WORKFLOW_CREATE_SOURCES.iter().map(|&kind| kind.to_owned()).collect()),
        })
    }

    fn view(&self, record: &DraftRecord, source: &WorkflowSource, principal_id: &str) -> Result<WorkflowDraftView> {
        let issues = self.issues(&record.text, &record.workflow_id, pending_templates(record))?;
        let current = source.revision == record.base.revision;
        let dirty = record.text != record.base.text || record.layout != record.base.layout;
        let you = record.owner == principal_id;
        Ok(WorkflowDraftView {
            workflow_id: record.workflow_id.clone(),
            owner: WorkflowDraftViewOwner {
                principal_id: record.owner.clone(),
                you,
            },
            revision: record.revision,
            created_at: record.created_at.clone(),
            updated_at: record.updated_at.clone(),
            base: WorkflowDraftViewBase {
                version: record.base.version.clone(),
                revision: record.base.revision.clone(),
                current,
                text: record.base.text.clone(),
                document: to_document(&record.base.text)?.unwrap_or(Json::Null),
            },
            text: record.text.clone(),
            document: to_document(&record.text)?,
            layout: record.layout.clone(),
            dirty,
            can_undo: you && !record.past.is_empty(),
            can_redo: you && !record.future.is_empty(),
            publish_blocked: publish_blocked(source, you, current, dirty, count_errors(&issues)),
            issues,
            custom_node_types: self.custom_node_types(),
            created: source.created.clone(),
        })
    }

    /// Sorted and de-duplicated; none before there is a generation.
    fn custom_node_types(&self) -> Option<Vec<String>> {
        let types = self.options.host.custom_node_types()?;
        let types: BTreeSet<String> = types.into_iter().filter(|r#type| is_custom_type(r#type)).collect();
        Some(types.into_iter().collect())
    }

    /// Without an active generation there is nothing to check templates, agents and workflows
    /// against, and a draft that looks clean here might not be (#182): the schema and graph
    /// findings still show, and one whole-workflow error says why the draft is not validated,
    /// which keeps it from publishing.
    fn issues(&self, text: &str, workflow_id: &str, pending: Vec<String>) -> Result<Vec<DraftIssue>> {
        let context = self.options.host.validation_context();
        let unvalidated = context.is_none();
        let mut context = context.unwrap_or_default();
        // A starter's templates (#1377) are written when the draft publishes: until then they
        // count as present, or the draft could never validate and so never publish.
        if !unvalidated && !pending.is_empty() {
            let known = context.has_template.take();
            context.has_template = Some(Rc::new(move |id: &str| {
                pending.iter().any(|template| template == id) || known.as_ref().is_none_or(|known| known(id))
            }));
        }
        let mut issues = validate_draft(text, workflow_id, &context)?;
        if unvalidated {
            let message = UNVALIDATED.to_owned();
            let issue = DraftIssue::new(DraftIssueSeverity::Error, message, String::new(), Vec::new());
            issues.insert(0, issue);
        }
        Ok(issues)
    }
}

/// Why publish is refused right now, or `None`.
fn publish_blocked(source: &WorkflowSource, you: bool, current: bool, dirty: bool, errors: usize) -> Option<String> {
    if !you {
        return Some("Only the person who opened this draft can publish it.".to_owned());
    }
    if !current {
        return Some(base_changed(source));
    }
    if let Some(reason) = unregistered(source) {
        return Some(reason);
    }
    if !dirty {
        return Some("Nothing has changed yet.".to_owned());
    }
    (errors > 0).then(|| format!("{} to fix before publishing.", plural(errors, "validation error")))
}

/// Why a draft whose base is not the file that is there now cannot be published.
fn base_changed(source: &WorkflowSource) -> String {
    match &source.created {
        Some(created) => file_exists(&created.path),
        None => "The workflow file changed since this draft was taken. Discard the draft and start again.".to_owned(),
    }
}

/// Why a new workflow, or a starter's template to write, cannot be: no configured pattern covers it.
fn unregistered(source: &WorkflowSource) -> Option<String> {
    let refusal = |path: &str, list: &str, pattern: Option<&String>| {
        let add = pattern.map(|pattern| format!(": add {pattern} to the configuration"));
        let add = add.unwrap_or_default();
        format!("{path} is not in the configuration's {list} paths{add} before publishing.")
    };
    let created = source.created.as_ref()?;
    if !created.covered {
        return Some(refusal(&created.path, "workflows", created.pattern.as_ref()));
    }
    let mut templates = created.templates.iter().flatten();
    let template = templates.find(|template| !template.kept && !template.covered)?;
    Some(refusal(&template.path, "templates", created.template_pattern.as_ref()))
}

fn file_exists(path: &str) -> String {
    format!(
        "A file already exists at {path}, and it is never overwritten. Discard this draft, or create the workflow \
         under another id."
    )
}

fn new_record(
    workflow_id: &str,
    caller: &DraftCaller,
    now: String,
    base: DraftRecordBase,
    text: String,
    layout: DraftLayout,
) -> DraftRecord {
    let (workflow_id, owner) = (workflow_id.to_owned(), caller.principal_id.clone());
    DraftRecord::new(
        workflow_id,
        owner,
        now.clone(),
        now,
        0,
        base,
        text,
        layout,
        Vec::new(),
        Vec::new(),
    )
}

fn instance_of(record: &DraftRecord) -> DraftInstance {
    DraftInstance {
        workflow_id: record.workflow_id.clone(),
        owner: record.owner.clone(),
        created_at: record.created_at.clone(),
        review_token: None,
        writes: None,
    }
}

fn snapshot_of(record: &DraftRecord) -> Snapshot {
    Snapshot {
        text: record.text.clone(),
        layout: record.layout.clone(),
    }
}

fn with(history: &[Snapshot], last: Snapshot) -> Vec<Snapshot> {
    let mut history = history.to_vec();
    history.push(last);
    history
}

fn trim_history(mut entries: Vec<Snapshot>) -> Vec<Snapshot> {
    let mut first = entries.len().saturating_sub(MAX_HISTORY);
    let mut length: usize = entries[first..].iter().map(|entry| string::len(&entry.text)).sum();
    while entries.len() - first > 1 && length > MAX_HISTORY_BYTES {
        length -= string::len(&entries[first].text);
        first += 1;
    }
    entries.split_off(first)
}

fn count_errors(issues: &[DraftIssue]) -> usize {
    let errors = issues
        .iter()
        .filter(|issue| issue.severity == DraftIssueSeverity::Error);
    errors.count()
}

/// The starter templates a draft still brings, which validation counts as present (#1377).
fn pending_templates(record: &DraftRecord) -> Vec<String> {
    let templates = record.templates.iter().flatten();
    let pending = templates.filter(|template| template.text.is_some());
    pending.map(|template| template.id.clone()).collect()
}

/// A text as the value it holds, or `None` when it does not parse.
fn to_document(text: &str) -> Result<Option<Json>> {
    let document = Document::parse(text, ParseOptions::default());
    if !document.errors.is_empty() {
        return Ok(None);
    }
    Ok(Some(document.to_js()?.into_json()))
}
