//! File-backed template authoring over the config writer lock; never reads protected run material.

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{Result, finish, node_path};
use orrery_core::util::hash::sha256;
use orrery_protocol::generated::templates::Identity;
use orrery_protocol::{
    ConfigApplyResult, TemplateAssignmentParams, TemplateAssignmentResult, TemplateCatalog, TemplateCreateParams,
    TemplateCreateResult, TemplateDeleteParams, TemplateDeleteResult, TemplateHistoryResult, TemplatePreview,
    TemplatePreviewParams, TemplatePublicationParams, TemplateRenameParams, TemplateRenameResult, TemplateSaveResult,
    TemplateSourceCandidate, TemplateSourceReview, TemplateVariantParams, TemplateVariantResult,
};
use orrery_sys::fs;

use crate::refusals::{invalid, stale};
use crate::source_files::{MAX_TEXT, Unwritable, if_present, slashed, writable};
use crate::{Check, ConfigHost};

mod catalog;
mod create;
mod history;
mod preview;
mod rename;
mod review;
mod rewrite;
mod save;

use catalog::{Loaded, Mode};

/// The most sources that are held pending at a time.
const MAX_PENDING: usize = 500;

pub struct TemplateAuthoringOptions {
    pub base_dir: String,
    pub host: Rc<dyn ConfigHost>,
}

pub struct TemplateAuthoringService {
    templates: Rc<Templates>,
}

/// The service's insides, which outlive a caller that stops waiting.
struct Templates {
    options: TemplateAuthoringOptions,
    /// Pending sources, keyed by their future file identity: pack variants and new templates (#1379).
    pending: RefCell<IndexMap<String, Pending>>,
}

/// A source that `save` may create.
#[derive(Clone, Debug)]
struct Pending {
    path: String,
    id: String,
    /// The template that a pack variant is of, as it was then. A new template has none.
    origin: Option<Origin>,
    catalog: String,
    generation: String,
}

#[derive(Clone, Debug)]
struct Origin {
    key: String,
    revision: String,
}

/// What a caller had read when it asked: refused once any of it has changed.
struct Seen<'a> {
    target: &'a Identity,
    catalog: &'a str,
    generation: &'a str,
}

macro_rules! seen {
    ($($params:ty),+ $(,)?) => {$(
        impl<'a> From<&'a $params> for Seen<'a> {
            fn from(params: &'a $params) -> Self {
                Self {
                    target: &params.target,
                    catalog: &params.expected_catalog_revision,
                    generation: &params.expected_config_generation,
                }
            }
        }
    )+};
}

seen!(
    TemplateAssignmentParams,
    TemplateCreateParams,
    TemplateDeleteParams,
    TemplatePreviewParams,
    TemplatePublicationParams,
    TemplateRenameParams,
    TemplateSourceCandidate,
    TemplateVariantParams,
);

impl TemplateAuthoringService {
    pub fn new(options: TemplateAuthoringOptions) -> Self {
        Self {
            templates: Rc::new(Templates {
                options,
                pending: RefCell::default(),
            }),
        }
    }

    pub async fn read(&self, target: Identity, authorize: Check) -> Result<TemplateCatalog> {
        authorize().await?;
        let loaded = self.templates.loaded(&target, Mode::Read).await?;
        authorize().await?;
        Ok(loaded.snapshot)
    }

    pub async fn validate(&self, candidate: TemplateSourceCandidate, authorize: Check) -> Result<TemplateSourceReview> {
        self.templates.validate(&candidate, &authorize).await
    }

    pub async fn preview(&self, params: TemplatePreviewParams, authorize: Check) -> Result<TemplatePreview> {
        self.templates.preview(&params, &authorize).await
    }

    /// A pack's own version of a template: its source, held pending until `save` creates the file.
    pub async fn variant(&self, params: TemplateVariantParams, authorize: Check) -> Result<TemplateVariantResult> {
        self.templates.variant(&params, &authorize).await
    }

    /// A new prompt template (#1379): derive its source and hold it pending, like a pack variant,
    /// until `save` creates the file exclusively. Writes nothing.
    pub async fn create(&self, params: TemplateCreateParams, authorize: Check) -> Result<TemplateCreateResult> {
        self.templates.create(&params, &authorize).await
    }

    pub async fn save(
        &self,
        candidate: TemplateSourceCandidate,
        candidate_revision: String,
        authorize: Check,
    ) -> Result<TemplateSaveResult> {
        let templates = self.templates.clone();
        finish(async move { templates.save(&candidate, candidate_revision, &authorize).await }).await
    }

    /// Delete a saved template's file (#1378). Refused, with the uses named, while any step or
    /// template uses it: a delete never leaves a reference dangling and never rewrites one. The
    /// file must still be the reviewed bytes, a regular file inside the configuration directory
    /// reached without a symlink; it is removed under the writer lock and nothing else is touched.
    pub async fn remove(&self, params: TemplateDeleteParams, authorize: Check) -> Result<TemplateDeleteResult> {
        let templates = self.templates.clone();
        finish(async move { templates.remove(&params, &authorize).await }).await
    }

    /// Rename a saved template's id (#1606), updating every use of it in the same reviewed change:
    /// each workflow step and decision-agent source that selects it (published at its next
    /// version), every `{{> id}}` include of it in another template or in a workflow's own text,
    /// and its own front matter. The file moves to `<newId>.md` in the same templates folder when
    /// it was named for its id and that folder exists and is configured; otherwise it keeps its
    /// name. `validate_only` is the review; the rename names its `review_token`. Refused while a
    /// configured source does not parse, while the new id is taken, or while a use cannot be
    /// rewritten exactly (one shared through a YAML alias with other text). One generation is
    /// activated, and every file is put back if activation refuses it. Unpublished workflow drafts
    /// are named, never rewritten.
    pub async fn rename(&self, params: TemplateRenameParams, authorize: Check) -> Result<TemplateRenameResult> {
        let templates = self.templates.clone();
        finish(async move { templates.rename(&params, &authorize).await }).await
    }

    pub async fn publish(&self, params: TemplatePublicationParams, authorize: Check) -> Result<ConfigApplyResult> {
        let templates = self.templates.clone();
        finish(async move { templates.publish(params, authorize).await }).await
    }

    /// Chooses a template for a workflow's step, comments kept.
    pub async fn assign(&self, params: TemplateAssignmentParams, authorize: Check) -> Result<TemplateAssignmentResult> {
        let templates = self.templates.clone();
        finish(async move { templates.assign(&params, &authorize).await }).await
    }

    pub async fn history(&self, key: String, target: Identity, authorize: Check) -> Result<TemplateHistoryResult> {
        self.templates.history(&key, &target, &authorize).await
    }
}

impl Templates {
    fn base_dir(&self) -> &str {
        &self.options.base_dir
    }

    /// The catalog as it is now, for a caller that wants it to be the one that it read.
    async fn current<'a>(&self, params: impl Into<Seen<'a>>) -> Result<Loaded> {
        let seen = params.into();
        let loaded = self.loaded(seen.target, Mode::Write).await?;
        loaded.fence(seen)?;
        Ok(loaded)
    }

    fn hold(&self, pending: Pending) -> String {
        let mut held = self.pending.borrow_mut();
        if held.len() >= MAX_PENDING {
            held.shift_remove_index(0);
        }
        // The stable key is the service's future configured file identity, never a renderer path.
        let key = asset_key(&pending.path);
        held.insert(key.clone(), pending);
        key
    }

    fn display(&self, path: &str) -> String {
        display(self.base_dir(), path)
    }

    async fn writable(&self, path: &str) -> Result<()> {
        let refusals = Unwritable {
            outside: "Save requires an asset inside this configuration directory. Import a local copy first.",
            linked: "Asset directory traverses a symlink.",
        };
        writable(self.base_dir(), path, refusals).await
    }
}

impl Loaded {
    fn fence<'a>(&self, seen: impl Into<Seen<'a>>) -> Result<()> {
        let seen = seen.into();
        if *seen.target != self.snapshot.target {
            return Err(stale("Template target changed."));
        }
        if seen.catalog != self.snapshot.catalog_revision || seen.generation != self.snapshot.generation {
            return Err(stale(
                "Template catalog or active generation changed. Reconcile retained source and review again.",
            ));
        }
        Ok(())
    }
}

/// A path relative to the configuration directory, `/`-separated, for messages.
fn display(base_dir: &str, path: &str) -> String {
    slashed(&node_path::relative(&node_path::resolve(&[base_dir]), path))
}

fn asset_key(path: &str) -> String {
    sha256(&node_path::resolve(&[path]))
}

async fn text(path: &str) -> Result<String> {
    let stat = fs::lstat(path).await?;
    if !stat.is_file()
        || stat.is_symbolic_link()
        || stat.size > MAX_TEXT as u64
        || fs::realpath(path).await? != node_path::resolve(&[path])
    {
        return Err(invalid(
            "Configured asset must be a bounded regular file without symlink traversal.",
        ));
    }
    Ok(fs::read_text(path).await?)
}

/// The text at `path`, or `None` when nothing is there.
async fn text_if_present(path: &str) -> Result<Option<String>> {
    if_present(text(path).await)
}
