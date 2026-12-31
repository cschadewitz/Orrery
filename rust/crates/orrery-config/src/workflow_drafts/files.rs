//! Where workflows, their drafts and their layouts are, and reading and writing them.

use orrery_base::{ErrorCode, OrreryError, Result, node_path};
use orrery_core::util::glob::expand_patterns;
use orrery_core::util::hash::sha256;
use orrery_core::workflow::parse_workflow;
use orrery_js::{json as js, string};
use orrery_model::OrreryConfig;

use orrery_protocol::DraftLayout;
use orrery_protocol::generated::workflow_drafts::{WorkflowDraftViewCreated, WorkflowDraftViewCreatedTemplates};
use orrery_sys::file_lock::{FileLockOptions, with_file_lock};
use orrery_sys::fs;

use super::target::{covered_by, managed};
use super::{Drafts, MAX_DRAFT_BYTES, MAX_TEXT, NEW_BASE_REVISION, NEW_BASE_VERSION};
use crate::config_of;
use crate::generated::workflow_drafts::{
    DRAFT_RECORD_SCHEMA, DraftRecord, DraftRecordTemplates, LAYOUT_FILE_SCHEMA, LayoutFile,
};
use crate::refusals::{invalid, stale};
use crate::source_files::{
    Unwritable, atomic_source, if_present, names_in, present, read_bounded, slashed, stays_inside, writable,
};

const DRAFTS_DIR: &str = ".drafts";
const LAYOUT_DIR: &str = ".layout";
/// Drafts of workflows that do not exist yet (#1373) live in one place under the configuration
/// directory, `.drafts/new/`, so they are found by id without a workflow file to sit beside.
const NEW_DIR: &str = "new";
/// The most workflow files that are searched for one.
const MAX_FILES: usize = 500;

/// A workflow's file, or where a new one's will be.
#[derive(Clone, Debug)]
pub(super) struct WorkflowSource {
    pub path: String,
    pub text: String,
    /// sha256 of `text`; for a new workflow, the empty base's, or `exists` once a file is at its path.
    pub revision: String,
    pub version: String,
    /// A workflow that does not exist yet (#1373).
    pub created: Option<WorkflowDraftViewCreated>,
}

/// A registered workflow file, as the registry would load it.
pub(super) struct ScannedWorkflow {
    pub path: String,
    pub text: String,
    pub id: String,
    pub version: String,
}

/// A workflow's source file, and why it cannot be edited here when it cannot.
#[derive(Default)]
pub(super) struct Located {
    pub source: Option<WorkflowSource>,
    pub reason: Option<String>,
}

/// Whether a command that takes a draft's lock may make the folder that drafts live in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DraftsFolder {
    Make,
    /// A command that needs a draft never makes the folder one would live in (#1892): none there, no draft.
    Expect,
}

pub(super) fn empty_layout() -> DraftLayout {
    DraftLayout {
        graphs: Default::default(),
    }
}

/// The published layout record's bytes.
pub(super) fn layout_file_text(workflow_id: &str, layout: &DraftLayout) -> String {
    let file = LayoutFile {
        workflow_id: workflow_id.to_owned(),
        graphs: layout.graphs.clone(),
    };
    js::stringify_indent(&file, 2) + "\n"
}

/// The layout in a layout file, whoever's it is. `None` when the file is not one.
pub(super) fn parse_layout_file(text: &str) -> Option<LayoutFile> {
    LAYOUT_FILE_SCHEMA.read(&js::parse(text).ok()?).ok()
}

impl Drafts {
    fn base_dir(&self) -> &str {
        &self.options.base_dir
    }

    /// The native path of one that is relative to the configuration directory and `/`-separated.
    pub(super) fn native(&self, relative: &str) -> String {
        let mut parts = vec![self.base_dir()];
        parts.extend(relative.split('/'));
        node_path::resolve(&parts)
    }

    /// The workflow's source file, or why it cannot be edited here.
    pub(super) async fn locate(&self, workflow_id: &str) -> Result<Located> {
        let config = config_of(&self.options.host.read_config().await?)?;
        if managed(&config.workflows) {
            return Ok(Located {
                source: None,
                reason: Some("Workflows from a managed release are read-only here.".to_owned()),
            });
        }
        // The last file wins on a duplicate id, as the registry does when it loads them.
        let files = self.scan(&config.workflows).await?;
        let Some(found) = files.into_iter().rfind(|file| file.id == workflow_id) else {
            let source = self.locate_new(workflow_id, &config).await?;
            return match source {
                Some(source) => Ok(Located {
                    source: Some(source),
                    reason: None,
                }),
                None => Err(OrreryError::new(
                    ErrorCode::WorkflowNotFound,
                    format!("workflow '{workflow_id}' is not configured"),
                )),
            };
        };
        let reason = if found.path.ends_with(".json") {
            Some("JSON workflows are read-only here.".to_owned())
        } else if self.writable(&found.path).await.is_err() {
            Some("This workflow lives outside the configuration directory.".to_owned())
        } else {
            self.linked_folder(&found.path).await?
        };
        Ok(Located {
            source: Some(WorkflowSource {
                revision: sha256(&found.text),
                path: found.path,
                text: found.text,
                version: found.version,
                created: None,
            }),
            reason,
        })
    }

    pub(super) async fn editable(&self, workflow_id: &str) -> Result<WorkflowSource> {
        match self.locate(workflow_id).await? {
            Located {
                source: Some(source),
                reason: None,
            } => Ok(source),
            Located { reason, .. } => Err(invalid(reason.as_deref().unwrap_or("This workflow cannot be edited."))),
        }
    }

    /// The files the configured patterns name.
    pub(super) async fn workflow_files(&self, patterns: &[String]) -> Result<Vec<String>> {
        let (patterns, base_dir) = (patterns.to_vec(), self.base_dir().to_owned());
        let paths = fs::blocking(move || expand_patterns(&patterns, &base_dir)).await?;
        if paths.len() > MAX_FILES {
            return Err(invalid("Too many workflow files to search."));
        }
        Ok(paths)
    }

    /// Every registered workflow file that parses, in the registry's order.
    pub(super) async fn scan(&self, patterns: &[String]) -> Result<Vec<ScannedWorkflow>> {
        let mut files = Vec::new();
        for path in self.workflow_files(patterns).await? {
            let Ok(text) = read_bounded(&path, MAX_TEXT).await else {
                continue;
            };
            if let Ok(workflow) = parse_workflow(&text, &path) {
                files.push(ScannedWorkflow {
                    path,
                    text,
                    id: workflow.id,
                    version: workflow.version,
                });
            }
        }
        Ok(files)
    }

    /// A never-published draft's pseudo-source: no file yet, an empty base.
    async fn locate_new(&self, workflow_id: &str, config: &OrreryConfig) -> Result<Option<WorkflowSource>> {
        let record = self.find_draft(&self.new_home(), workflow_id).await?;
        let Some(DraftRecord {
            created: Some(created),
            templates,
            ..
        }) = record
        else {
            return Ok(None);
        };
        let source = self.new_source(&created.path, config, templates.as_deref()).await?;
        Ok(Some(source))
    }

    pub(super) async fn new_source(
        &self,
        relative: &str,
        config: &OrreryConfig,
        templates: Option<&[DraftRecordTemplates]>,
    ) -> Result<WorkflowSource> {
        let path = self.native(relative);
        let exists = present(&path).await?;
        let covered = covered_by(&config.workflows, relative, self.base_dir())?;
        let mut created = WorkflowDraftViewCreated {
            pattern: (!covered).then(|| format!("{}/*.yaml", node_path::posix::dirname(relative))),
            ..WorkflowDraftViewCreated::new(relative.to_owned(), covered)
        };
        if let Some(templates) = templates {
            let mut rows = Vec::with_capacity(templates.len());
            for template in templates {
                rows.push(WorkflowDraftViewCreatedTemplates {
                    id: template.id.clone(),
                    path: template.path.clone(),
                    // Kept when it was there at creation, or appeared since: a template is never overwritten.
                    kept: template.text.is_none() || present(&self.native(&template.path)).await?,
                    covered: covered_by(&config.templates, &template.path, self.base_dir())?,
                });
            }
            let uncovered = rows.iter().find(|row| !row.kept && !row.covered);
            created.template_pattern = uncovered.map(|row| {
                let folder = row.path.split('/').next().unwrap_or_default();
                format!("{folder}/**/*.md")
            });
            created.templates = Some(rows);
        }
        Ok(WorkflowSource {
            path,
            text: String::new(),
            revision: if exists { "exists" } else { NEW_BASE_REVISION }.to_owned(),
            version: NEW_BASE_VERSION.to_owned(),
            created: Some(created),
        })
    }

    /// Where the never-published drafts live; a pseudo-source so the draft helpers take it.
    pub(super) fn new_home(&self) -> WorkflowSource {
        WorkflowSource {
            path: node_path::join(&[self.base_dir(), DRAFTS_DIR, NEW_DIR, "_"]),
            text: String::new(),
            revision: NEW_BASE_REVISION.to_owned(),
            version: NEW_BASE_VERSION.to_owned(),
            created: Some(WorkflowDraftViewCreated::new(String::new(), false)),
        }
    }

    /// A path publish or a new draft writes, which may not exist yet (#1373): the workflow file,
    /// its `.layout` sidecar, or the never-published drafts folder. The path itself, or else its
    /// nearest existing ancestor, must resolve to the same place inside the configuration
    /// directory as it names, so no symlink on the way is followed. Checked before any directory
    /// is made or anything read, so a refusal has no side effects.
    pub(super) async fn contained(&self, path: &str, what: &str) -> Result<()> {
        let refused = || {
            invalid(format!(
                "{what} must live inside the configuration directory, reached without a symlink."
            ))
        };
        let root = node_path::resolve(&[self.base_dir()]);
        let base = fs::realpath(&root).await?;
        let target = node_path::resolve(&[path]);
        let inside = |from: &str| {
            let relative = node_path::relative(from, &target);
            !relative.is_empty() && stays_inside(&relative)
        };
        // An absolute pattern may name the configuration directory by either spelling.
        let from = if inside(&root) {
            &root
        } else if inside(&base) {
            &base
        } else {
            return Err(refused());
        };
        let mut ancestor = target.as_str();
        loop {
            if let Some(real) = if_present(fs::realpath(ancestor).await.map_err(Into::into))? {
                let as_named = node_path::relative(&base, &real) == node_path::relative(from, ancestor);
                return if ancestor == from || as_named {
                    Ok(())
                } else {
                    Err(refused())
                };
            }
            let parent = node_path::dirname(ancestor);
            if parent == ancestor {
                return Err(invalid(format!("{what} cannot be verified.")));
            }
            ancestor = parent;
        }
    }

    /// A path for a refusal: relative to the configuration directory where it is inside it.
    pub(super) fn shown(&self, path: &str) -> String {
        let relative = node_path::relative(self.base_dir(), path);
        if relative.starts_with("..") || node_path::is_absolute(&relative) {
            path.to_owned()
        } else {
            slashed(&relative)
        }
    }

    pub(super) async fn writable(&self, path: &str) -> Result<()> {
        let refusals = Unwritable {
            outside: "The workflow must live inside the configuration directory.",
            linked: "The workflow directory traverses a symlink.",
        };
        writable(self.base_dir(), path, refusals).await
    }

    /// Why the folders beside a workflow file cannot be used: a draft or a layout kept through a
    /// link would be read from, or written to, wherever the link points.
    pub(super) async fn linked_folder(&self, source_path: &str) -> Result<Option<String>> {
        for name in [DRAFTS_DIR, LAYOUT_DIR] {
            let dir = node_path::join(&[node_path::dirname(source_path), name]);
            let stat = if_present(fs::lstat(&dir).await.map_err(Into::into))?;
            if stat.is_some_and(|stat| stat.is_symbolic_link()) {
                return Ok(Some(format!(
                    "The folder {} is a symlink. Replace it with a real folder to edit this workflow.",
                    self.shown(&dir)
                )));
            }
        }
        Ok(None)
    }

    async fn refuse_linked(&self, source_path: &str) -> Result<()> {
        match self.linked_folder(source_path).await? {
            Some(linked) => Err(invalid(linked)),
            None => Ok(()),
        }
    }

    pub(super) fn drafts_dir(&self, source: &WorkflowSource) -> String {
        if source.created.is_some() {
            node_path::join(&[self.base_dir(), DRAFTS_DIR, NEW_DIR])
        } else {
            node_path::join(&[node_path::dirname(&source.path), DRAFTS_DIR])
        }
    }

    pub(super) fn draft_path(&self, source: &WorkflowSource, record: &DraftRecord) -> String {
        // A principal id is the daemon's, but it is not a filename: hash it.
        let owner = &sha256(&record.owner)[..16];
        node_path::join(&[
            &self.drafts_dir(source),
            &format!("{}@{owner}.json", record.workflow_id),
        ])
    }

    pub(super) fn layout_path(&self, source_path: &str, workflow_id: &str) -> String {
        node_path::join(&[
            node_path::dirname(source_path),
            LAYOUT_DIR,
            &format!("{workflow_id}.json"),
        ])
    }

    /// One lock per workflow: the draft's revision check and its write happen inside it.
    pub(super) async fn locked<T>(
        &self,
        source: &WorkflowSource,
        workflow_id: &str,
        folder: DraftsFolder,
        command: impl AsyncFnOnce() -> Result<T>,
    ) -> Result<T> {
        let dir = self.verified_drafts(source).await?;
        match folder {
            DraftsFolder::Make => drop(fs::mkdir_all(&dir).await?),
            DraftsFolder::Expect if !present(&dir).await? => {
                return Err(stale("This draft no longer exists. Open the workflow again."));
            }
            DraftsFolder::Expect => {}
        }
        let lock = node_path::join(&[&dir, &format!("{workflow_id}.lock")]);
        with_file_lock(lock, &FileLockOptions::default(), async |_| command().await).await
    }

    /// The drafts folder, verified before it is read, made or written. For a never-published
    /// workflow (#1373), `.drafts/new` is not beside a file already checked, so it is held to the
    /// same containment as publish; beside a workflow file, the folder must not be a link.
    pub(super) async fn verified_drafts(&self, source: &WorkflowSource) -> Result<String> {
        let dir = self.drafts_dir(source);
        if source.created.is_some() {
            self.contained(&dir, "The new-workflow drafts folder").await?;
        } else {
            self.refuse_linked(&source.path).await?;
        }
        Ok(dir)
    }

    pub(super) async fn find_draft(&self, source: &WorkflowSource, workflow_id: &str) -> Result<Option<DraftRecord>> {
        let dir = self.verified_drafts(source).await?;
        let mut mine = draft_names(names_in(&dir).await?, workflow_id);
        mine.sort_by(|a, b| string::compare(a, b));
        for name in mine {
            let text = read_bounded(&node_path::join(&[&dir, &name]), MAX_DRAFT_BYTES).await?;
            let value = js::parse(&text).map_err(OrreryError::foreign)?;
            if let Ok(record) = DRAFT_RECORD_SCHEMA.read::<DraftRecord>(&value)
                && record.workflow_id == workflow_id
            {
                return Ok(Some(record));
            }
        }
        Ok(None)
    }

    /// How many drafts of a workflow there are, whoever's they are.
    pub(super) async fn count_drafts(&self, source: &WorkflowSource, workflow_id: &str) -> Result<i64> {
        let names = names_in(&self.drafts_dir(source)).await?;
        Ok(draft_names(names, workflow_id).len() as i64)
    }

    pub(super) async fn write_draft(&self, source: &WorkflowSource, record: &DraftRecord, create: bool) -> Result<()> {
        let path = self.draft_path(source, record);
        if node_path::basename(&path).contains(['\\', '/']) {
            return Err(invalid("Draft name is invalid."));
        }
        let text = js::stringify(record) + "\n";
        if string::byte_len(&text) > MAX_DRAFT_BYTES {
            let brings_templates = record
                .templates
                .iter()
                .flatten()
                .any(|template| template.text.is_some());
            return Err(invalid(if brings_templates {
                "The draft with this starter's templates would be too large to save. Start from a smaller starter."
            } else {
                "The draft would be too large to save. Undo history is kept within a bound; make a smaller change."
            }));
        }
        atomic_source(&path, &text, create).await
    }

    pub(super) async fn published_layout(&self, source_path: &str, workflow_id: &str) -> Result<DraftLayout> {
        self.refuse_linked(source_path).await?;
        let text = read_bounded(&self.layout_path(source_path, workflow_id), MAX_TEXT).await;
        let file = if_present(text)?.and_then(|text| parse_layout_file(&text));
        Ok(match file {
            Some(file) if file.workflow_id == workflow_id => DraftLayout { graphs: file.graphs },
            _ => empty_layout(),
        })
    }
}

/// The names of a workflow's drafts.
fn draft_names(mut names: Vec<String>, workflow_id: &str) -> Vec<String> {
    let prefix = format!("{workflow_id}@");
    names.retain(|name| name.starts_with(&prefix) && name.ends_with(".json"));
    names
}
