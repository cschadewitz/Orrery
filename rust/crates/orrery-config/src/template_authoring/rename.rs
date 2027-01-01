//! Renaming a template together with everything that names it (#1606).

use std::rc::Rc;

use indexmap::IndexSet;
use orrery_base::{Json, OrreryError, Result, json, node_path};
use orrery_core::util::hash::sha256;
use orrery_core::workflow::parse_workflow;
use orrery_js::json as js;
use orrery_js::string::compare;
use orrery_protocol::generated::config::ConfigApplyResultOutcome;
use orrery_protocol::{ConfigApplyResult, TemplateRenameParams, TemplateRenameResult};
use orrery_sys::fs;

use super::catalog::{Loaded, Mode, Source, catalog_diagnostics, selections};
use super::rewrite::{includes, rename_in_body, rename_uses, with_id};
use super::save::unchecked;
use super::{Templates, asset_key, text_if_present};
use crate::refusals::{invalid, one_or, stale};
use crate::source_files::{atomic_source, read_bounded};
use crate::workflow_drafts::target::covered_by;
use crate::{Check, activate, exclusive};

/// The most bytes of one workflow draft file read to check it for uses (a draft's own bound).
const MAX_DRAFT_BYTES: usize = 8 * 1024 * 1024;
/// The most workflow drafts that are searched for uses.
const MAX_DRAFTS: usize = 500;
const RENAME_AGAIN: &str = "The prompt templates changed since this review. Review the rename again.";

/// A file that the rename writes, with the bytes it was read as.
struct Rewritten {
    path: String,
    text: String,
    next: String,
}

/// The rename's review, and what it does.
struct Plan {
    review: TemplateRenameResult,
    source: Source,
    new_path: String,
    files: Vec<Rewritten>,
}

impl Plan {
    fn moves(&self) -> bool {
        self.new_path != self.source.path
    }

    /// Refuses a review that is not the one that the caller read, and a rename that cannot be checked
    /// completely: a configured source that does not parse.
    fn is_as_reviewed(&self, token: Option<&String>) -> Result<()> {
        if token != Some(&self.review.review_token) {
            return Err(stale(RENAME_AGAIN));
        }
        if !self.review.unchecked.is_empty() {
            return Err(unchecked(&self.review.unchecked, "rename"));
        }
        Ok(())
    }
}

/// Every write, with what was there before (`None`: nothing), and every file that was removed: undone
/// newest first, and only while the bytes on disk are still the ones this rename wrote.
struct Moves<'a> {
    templates: &'a Templates,
    written: Vec<Written>,
    removed: Vec<Removed>,
}

#[derive(Clone)]
struct Written {
    path: String,
    text: String,
    previous: Option<String>,
}

#[derive(Clone)]
struct Removed {
    path: String,
    text: String,
}

impl Moves<'_> {
    /// At each mutation boundary: the file is still exactly the bytes the review planned from, or
    /// the rename stops before touching it, so another writer's edit is never replaced or removed.
    async fn unchanged(&self, path: &str, text: &str) -> Result<()> {
        if text_if_present(path).await?.as_deref() == Some(text) {
            return Ok(());
        }
        Err(stale(format!(
            "{} changed since review. Nothing of it was overwritten. Review the rename again.",
            self.templates.display(path)
        )))
    }

    async fn replace(&mut self, path: &str, text: &str, next: &str) -> Result<()> {
        self.unchanged(path, text).await?;
        atomic_source(path, next, false).await?;
        self.written.push(Written {
            path: path.to_owned(),
            text: next.to_owned(),
            previous: Some(text.to_owned()),
        });
        Ok(())
    }

    /// Moved: the new file is created exclusively, then the old one goes.
    async fn move_to(&mut self, new_path: &str, file: &Rewritten) -> Result<()> {
        atomic_source(new_path, &file.next, true).await.map_err(|error| {
            if error.is_errno("EEXIST") {
                invalid(format!(
                    "A file is already at {}. Choose another id.",
                    self.templates.display(new_path)
                ))
            } else {
                error
            }
        })?;
        self.written.push(Written {
            path: new_path.to_owned(),
            text: file.next.clone(),
            previous: None,
        });
        self.unchanged(&file.path, &file.text).await?;
        fs::unlink(&file.path).await?;
        self.removed.push(Removed {
            path: file.path.clone(),
            text: file.text.clone(),
        });
        Ok(())
    }

    /// The caller may still write, and every file is as this rename left it.
    fn still_as_left(&self, authorize: &Check) -> Check {
        let (authorize, base_dir) = (authorize.clone(), self.templates.base_dir().to_owned());
        let (written, removed) = (Rc::new(self.written.clone()), Rc::new(self.removed.clone()));
        Rc::new(move || {
            let (authorize, base_dir) = (authorize.clone(), base_dir.clone());
            let (written, removed) = (written.clone(), removed.clone());
            Box::pin(async move {
                authorize().await?;
                for item in &*written {
                    if text_if_present(&item.path).await?.as_ref() != Some(&item.text) {
                        let shown = super::display(&base_dir, &item.path);
                        return Err(stale(format!("{shown} changed during activation.")));
                    }
                }
                for item in &*removed {
                    if text_if_present(&item.path).await?.is_some() {
                        let shown = super::display(&base_dir, &item.path);
                        return Err(stale(format!("{shown} came back during activation.")));
                    }
                }
                Ok(())
            })
        })
    }

    /// Puts everything back, and says what the rename fails with: its cause, or what could not be put
    /// back and why. Another writer's edit is never overwritten: it is kept and reported, so a partial
    /// recovery is never presented as a full one.
    async fn undo(self, cause: OrreryError) -> OrreryError {
        let mut left = Vec::new();
        for item in self.removed.iter().rev() {
            let shown = self.templates.display(&item.path);
            match atomic_source(&item.path, &item.text, true).await {
                Ok(()) => {}
                Err(error) if error.is_errno("EEXIST") => {
                    let there = text_if_present(&item.path).await.ok().flatten();
                    if there.as_ref() != Some(&item.text) {
                        left.push(format!(
                            "{shown} (another writer created it again; their file was kept)"
                        ));
                    }
                }
                Err(error) => left.push(format!("{shown} ({})", error.message())),
            }
        }
        for item in self.written.iter().rev() {
            let shown = self.templates.display(&item.path);
            let undone = async {
                if text_if_present(&item.path).await?.as_ref() != Some(&item.text) {
                    return Ok(false);
                }
                match &item.previous {
                    None => fs::unlink(&item.path).await?,
                    Some(previous) => atomic_source(&item.path, previous, false).await?,
                }
                Ok(true)
            };
            match undone.await {
                Ok(true) => {}
                Ok(false) => left.push(format!(
                    "{shown} (another writer changed it after the rename; their edit was kept)"
                )),
                Err(error) => {
                    let error: OrreryError = error;
                    left.push(format!("{shown} ({})", error.message()));
                }
            }
        }
        let _ = self.templates.options.host.changed().await;
        if left.is_empty() {
            return cause;
        }
        invalid(format!(
            "Renaming failed ({}) and could not put back {}. The other files were put back; reconcile {} by hand.",
            cause.message(),
            left.join("; "),
            one_or(left.len(), "that file", "those files"),
        ))
    }
}

impl Templates {
    pub(super) async fn rename(
        &self,
        params: &TemplateRenameParams,
        authorize: &Check,
    ) -> Result<TemplateRenameResult> {
        exclusive(&*self.options.host, async || {
            authorize().await?;
            let loaded = self.current(params).await?;
            let plan = self.rename_plan(&loaded, params).await?;
            if params.validate_only == Some(true) {
                authorize().await?;
                return Ok(plan.review);
            }
            plan.is_as_reviewed(params.review_token.as_ref())?;
            for path in plan.files.iter().map(|file| &file.path).chain([&plan.new_path]) {
                self.writable(path).await?;
            }
            authorize().await?;
            // The final guard: the same fence, the same bytes, the same review.
            let current = self.current(params).await?;
            let plan = self.rename_plan(&current, params).await?;
            plan.is_as_reviewed(params.review_token.as_ref())?;

            let mut moves = Moves {
                templates: self,
                written: Vec::new(),
                removed: Vec::new(),
            };
            let apply = match self.carry_out(&plan, &current, &mut moves, authorize).await {
                Ok(apply) => apply,
                Err(cause) => return Err(moves.undo(cause).await),
            };
            // Activation is recorded as Apply records it, for the templates this rename wrote.
            let after = self.loaded(&params.target, Mode::Write).await?;
            if apply.outcome == ConfigApplyResultOutcome::Applied {
                let same = |a: &str, b: &str| node_path::resolve(&[a]) == node_path::resolve(&[b]);
                let sources = after.sources.iter();
                let renamed = sources.filter(|source| moves.written.iter().any(|item| same(&item.path, &source.path)));
                let revisions = renamed.map(|source| (&*source.key, &*source.revision));
                self.record_history(revisions, Some(&apply.status.active_generation))
                    .await?;
            }
            authorize().await?;
            Ok(TemplateRenameResult {
                renamed: true,
                apply: Some(apply),
                snapshot: after.snapshot,
                ..plan.review
            })
        })
        .await
    }

    async fn carry_out(
        &self,
        plan: &Plan,
        current: &Loaded,
        moves: &mut Moves<'_>,
        authorize: &Check,
    ) -> Result<ConfigApplyResult> {
        for file in &plan.files {
            if file.path == plan.source.path && plan.moves() {
                moves.move_to(&plan.new_path, file).await?;
            } else {
                moves.replace(&file.path, &file.text, &file.next).await?;
            }
        }
        // The renamed template's history follows it to its new file, and is put back with the rest.
        if plan.moves() {
            let history = self
                .rekeyed_history(&plan.source.key, &asset_key(&plan.new_path))
                .await?;
            if let Some(history) = history {
                self.writable(&history.path).await?;
                moves.replace(&history.path, &history.previous, &history.text).await?;
            }
        }
        self.options.host.changed().await?;
        activate(
            &self.options.host,
            current.view.config.revision.clone(),
            current.snapshot.generation.clone(),
            moves.still_as_left(authorize),
            "the renamed template",
        )
        .await
    }

    /// The rename's review and every file it writes, with the bytes each was read as. Fails with
    /// `CONFIG_INVALID` for what no review can resolve: a new id that is taken or the same, a
    /// template that does not parse, a pack variant it would strand or adopt, a file at the new path.
    async fn rename_plan(&self, loaded: &Loaded, params: &TemplateRenameParams) -> Result<Plan> {
        let source = loaded.source(&params.key);
        let Some(source) = source.filter(|source| source.revision == params.expected_source_revision) else {
            return Err(stale(RENAME_AGAIN));
        };
        let Some(id) = source.id() else {
            return Err(invalid(
                "This prompt template does not parse. Repair its front matter first.",
            ));
        };
        let new_id = &*params.new_id;
        self.nameable(loaded, id, new_id)?;
        let unchecked = self.uses(loaded, &source.key).unchecked;
        let mut updates = Vec::new();
        let mut files = Vec::new();
        let mut sources = loaded.sources.clone();
        let mut workflows = loaded.workflows.clone();
        // Rewrites are only worked out once nothing is unchecked; the refusal names what is.
        if unchecked.is_empty() {
            for item in &mut workflows {
                let Some(renamed) = rename_uses(item, id, new_id, &self.display(&item.path))? else {
                    continue;
                };
                updates.extend(renamed.uses);
                item.workflow = parse_workflow(&renamed.text, &item.path)?;
                files.push(Rewritten {
                    path: item.path.clone(),
                    text: std::mem::replace(&mut item.text, renamed.text.clone()),
                    next: renamed.text,
                });
            }
            for item in &mut sources {
                let Some(user) = item.id().filter(|_| item.key != source.key) else {
                    continue;
                };
                if !item.partials.iter().any(|partial| partial == id) {
                    continue;
                }
                let next = rename_in_body(&item.text, id, new_id, &self.display(&item.path))?;
                updates.push(format!("template:{user}"));
                files.push(Rewritten {
                    path: item.path.clone(),
                    text: item.text.clone(),
                    next: next.clone(),
                });
                *item = Source::new(item.key.clone(), item.path.clone(), next);
            }
        }
        let next = with_id(&source.text, id, new_id, &self.display(&source.path))?;
        files.push(Rewritten {
            path: source.path.clone(),
            text: source.text.clone(),
            next: next.clone(),
        });
        let new_path = self.rename_target(loaded, &source.path, id, new_id).await?;
        for item in sources.iter_mut().filter(|item| item.key == source.key) {
            *item = Source::new(asset_key(&new_path), new_path.clone(), next.clone());
        }
        // The catalog as it will be: still exactly valid, every use of the old id gone.
        if unchecked.is_empty() {
            if let Some(error) = catalog_diagnostics(&mut sources, &workflows, &|path| self.display(path), None).first()
            {
                return Err(invalid(format!(
                    "The renamed catalog would not be valid: {} Repair it before renaming.",
                    error.message
                )));
            }
            let included = sources
                .iter()
                .flat_map(|item| &item.partials)
                .any(|partial| partial == id);
            let mut choices = workflows.iter().flat_map(|item| selections(&item.workflow));
            if included || choices.any(|choice| choice.template_id.as_deref() == Some(id)) {
                return Err(invalid(format!(
                    "Could not rewrite every use of {id}. Change them by hand first."
                )));
            }
        }
        let drafts = self.drafts_using(loaded, id).await?;
        let (path, shown_new) = (self.display(&source.path), self.display(&new_path));
        let review_token = sha256(&js::stringify(&json!([
            loaded.snapshot.catalog_revision,
            loaded.snapshot.generation,
            source.key,
            source.revision,
            id,
            new_id,
            path,
            shown_new,
            updates,
            unchecked,
            drafts,
        ])));
        Ok(Plan {
            review: TemplateRenameResult::new(
                false,
                id.to_owned(),
                new_id.to_owned(),
                path,
                shown_new,
                updates,
                unchecked,
                drafts,
                review_token,
                loaded.snapshot.clone(),
            ),
            source: source.clone(),
            new_path,
            files,
        })
    }

    /// Refuses a new id that is taken, or that changes which template a pack variant is of.
    fn nameable(&self, loaded: &Loaded, id: &str, new_id: &str) -> Result<()> {
        if new_id == id {
            return Err(invalid("The new id is the same as the old one."));
        }
        if let Some(taken) = loaded.sources.iter().find(|item| item.id() == Some(new_id)) {
            return Err(invalid(format!(
                "Template ID {new_id} already exists in {}. Choose another ID.",
                self.display(&taken.path)
            )));
        }
        // A pack variant is `<pack>/<id>`: renaming the base would strand it, and a variant of the new
        // id would adopt this one.
        let variants_of = |base: &str| -> Vec<&str> {
            let ids = loaded.sources.iter().filter_map(Source::id);
            ids.filter(|other| other.split_once('/').is_some_and(|(_, of)| of == base))
                .collect()
        };
        let stranded = variants_of(id);
        if !stranded.is_empty() {
            return Err(invalid(format!(
                "{} {} of {id} and would no longer override it. Rename or delete {} first.",
                stranded.join(", "),
                one_or(stranded.len(), "is a pack variant", "are pack variants"),
                one_or(stranded.len(), "it", "them"),
            )));
        }
        let adopted = variants_of(new_id);
        if !adopted.is_empty() {
            return Err(invalid(format!(
                "{} would become {} of {new_id}. Choose another ID.",
                adopted.join(", "),
                one_or(adopted.len(), "a pack variant", "pack variants"),
            )));
        }
        Ok(())
    }

    /// Where the renamed template is saved: `<newId><ext>` under the same templates folder when the
    /// file is named for its id (`<folder>/<id><ext>`), the new file's folder already exists as a
    /// real folder (none is made) and a configured pattern takes the new path; else its own file.
    /// A file already at that path refuses the rename.
    async fn rename_target(&self, loaded: &Loaded, path: &str, id: &str, new_id: &str) -> Result<String> {
        let extension = node_path::extname(path);
        let native = |id: &str| node_path::join(&id.split('/').collect::<Vec<_>>());
        let named = format!("{}{extension}", native(id));
        let Some(root) = path.strip_suffix(&named).filter(|root| root.ends_with(node_path::SEP)) else {
            return Ok(path.to_owned());
        };
        let move_to = format!("{}{extension}", node_path::join(&[root, &native(new_id)]));
        if !covered_by(&loaded.config.templates, &self.display(&move_to), self.base_dir())? {
            return Ok(path.to_owned());
        }
        let folder = fs::lstat(node_path::dirname(&move_to)).await;
        if !folder.is_ok_and(|folder| folder.is_directory() && !folder.is_symbolic_link()) {
            return Ok(path.to_owned());
        }
        if fs::lstat(&move_to).await.is_ok() {
            return Err(invalid(format!(
                "A file is already at {}. Choose another ID.",
                self.display(&move_to)
            )));
        }
        Ok(move_to)
    }

    /// The workflows whose unpublished drafts name `id` (a step's template, an include, a starter
    /// template) or cannot be read to check, sorted. Drafts live in `.drafts/` beside each
    /// configured workflow's folder and in `.drafts/new/`. Read only to name them.
    async fn drafts_using(&self, loaded: &Loaded, id: &str) -> Result<Vec<String>> {
        let mut folders = IndexSet::from([node_path::join(&[self.base_dir(), ".drafts", "new"])]);
        let parsed = loaded.workflows.iter().map(|item| &item.path);
        for path in parsed.chain(&loaded.unparsed_workflows) {
            folders.insert(node_path::join(&[node_path::dirname(path), ".drafts"]));
        }
        let mut found = IndexSet::new();
        let mut seen = 0;
        for folder in folders {
            let mut names = fs::readdir(&folder).await.unwrap_or_default();
            names.retain(|name| name.ends_with(".json"));
            names.sort_by(|a, b| compare(a, b));
            for name in names {
                seen += 1;
                if seen > MAX_DRAFTS {
                    return Err(invalid("Too many workflow drafts to search."));
                }
                let end = name
                    .rfind('@')
                    .filter(|at| *at > 0)
                    .unwrap_or(name.len() - ".json".len());
                let workflow_id = &name[..end];
                match draft_uses(&node_path::join(&[&folder, &name]), workflow_id, id).await {
                    Some(true) => found.insert(workflow_id.to_owned()),
                    Some(false) => false,
                    None => found.insert(format!("{workflow_id} (could not be read)")),
                };
            }
        }
        found.sort_by(|a, b| compare(a, b));
        Ok(found.into_iter().collect())
    }
}

/// Whether a draft names a template; `None` when it cannot be read to check.
async fn draft_uses(path: &str, workflow_id: &str, id: &str) -> Option<bool> {
    let record = js::parse(&read_bounded(path, MAX_DRAFT_BYTES).await.ok()?).ok()?;
    let Json::String(text) = record.get("text")? else {
        return None;
    };
    // A draft is always YAML text, whatever its workflow file is.
    let workflow = parse_workflow(text, &format!("{workflow_id}.yaml")).ok()?;
    if selections(&workflow)
        .iter()
        .any(|choice| choice.template_id.as_deref() == Some(id))
        || includes(&js::to_value(&workflow), id)
    {
        return Some(true);
    }
    match record.get("templates") {
        None | Some(Json::Null) => Some(false),
        Some(Json::Array(templates)) => Some(
            templates
                .iter()
                .any(|template| template.get("id").and_then(Json::as_str) == Some(id)),
        ),
        Some(_) => None,
    }
}
