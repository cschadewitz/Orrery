//! New sources, held until `save` creates their file: nothing here writes.

use orrery_base::{Result, node_path};
use orrery_core::template::parse_prompt_template;
use orrery_core::util::glob::matches_glob;
use orrery_protocol::{TemplateCreateParams, TemplateCreateResult, TemplateVariantParams, TemplateVariantResult};
use orrery_sys::fs;

use super::catalog::any_template_in;
use super::rewrite::{Front, skeleton, with_identity};
use super::{Origin, Pending, Templates};
use crate::Check;
use crate::refusals::{invalid, stale};
use crate::source_files::{if_present, stays_inside};
use crate::workflow_drafts::target::covered_by;

const NO_NEW_ID: &str = "The template to copy has front matter that cannot carry a new ID.";

impl Templates {
    pub(super) async fn variant(
        &self,
        params: &TemplateVariantParams,
        authorize: &Check,
    ) -> Result<TemplateVariantResult> {
        authorize().await?;
        let loaded = self.current(params).await?;
        let source = loaded.source(&params.key);
        let source = source.filter(|source| source.revision == params.expected_source_revision);
        let Some((source, origin_id)) = source.and_then(|source| Some((source, source.id()?))) else {
            return Err(stale("Variant origin changed."));
        };
        let id = format!("{}/{origin_id}", params.pack);
        if loaded.has_template(&id) {
            return Err(invalid("Pack variant already exists."));
        }
        let name = format!("{}.{}", params.pack, node_path::basename(&source.path));
        let path = node_path::join(&[node_path::dirname(&source.path), &name]);
        self.writable(&path).await?;
        if anything_at(&path).await? {
            return Err(invalid(
                "Variant source filename is already in use. Choose another pack name.",
            ));
        }
        let mut admitted = false;
        for pattern in &loaded.config.templates {
            admitted = admitted || matches_glob(&path, &node_path::resolve(&[self.base_dir(), pattern]))?;
        }
        if !admitted {
            return Err(invalid(
                "Configured template patterns do not admit a sibling variant. Extend the pattern in Config first.",
            ));
        }
        let Some(front) = Front::of(&source.text) else {
            return Err(invalid("Variant origin needs YAML front matter."));
        };
        let Some(text) = front.with_id(|_| true, &id) else {
            return Err(invalid("Variant ID needs a scalar source span."));
        };
        parse_prompt_template(&text, None)?;
        authorize().await?;
        self.current(params).await?;
        let key = self.hold(Pending {
            path,
            id,
            origin: Some(Origin {
                key: source.key.clone(),
                revision: source.revision.clone(),
            }),
            catalog: loaded.snapshot.catalog_revision.clone(),
            generation: loaded.snapshot.generation.clone(),
        });
        Ok(TemplateVariantResult { key, text })
    }

    pub(super) async fn create(
        &self,
        params: &TemplateCreateParams,
        authorize: &Check,
    ) -> Result<TemplateCreateResult> {
        authorize().await?;
        let loaded = self.current(params).await?;
        let snapshot = &loaded.snapshot;
        let Some(target) = &snapshot.create_target else {
            let refused = snapshot.create_refused.as_deref();
            return Err(invalid(refused.unwrap_or("New templates cannot be created here.")));
        };
        let (id, name) = (&params.id, &params.name);
        if let Some(taken) = loaded.sources.iter().find(|source| source.id() == Some(id)) {
            return Err(invalid(format!(
                "Template ID {id} already exists in {}. Choose another ID.",
                self.display(&taken.path)
            )));
        }
        let shown = node_path::posix::join(&[&target.folder, &format!("{id}.md")]);
        if !covered_by(&loaded.config.templates, &shown, self.base_dir())? {
            let pattern = target.pattern.clone();
            return Err(invalid(format!(
                "{shown} is not in the configuration's templates paths: add {} to the configuration first.",
                pattern.unwrap_or_else(|| any_template_in(&target.folder))
            )));
        }
        let path = node_path::resolve(&[self.base_dir(), &shown]);
        self.existing_folder(&path).await?;
        if anything_at(&path).await? {
            return Err(invalid(format!(
                "A file already exists at {shown}, and it is never overwritten. Choose another ID."
            )));
        }
        let text = match &params.from {
            None => skeleton(id, name),
            Some(from) => {
                let origin = loaded
                    .source(&from.key)
                    .filter(|origin| origin.template.is_some() && origin.revision == from.expected_source_revision);
                let Some(origin) = origin else {
                    return Err(stale(
                        "The template to copy changed. Read the catalog and choose it again.",
                    ));
                };
                with_identity(&origin.text, id, name)?
            }
        };
        let Ok(parsed) = parse_prompt_template(&text, None) else {
            return Err(invalid(format!("{NO_NEW_ID} Repair it first.")));
        };
        if parsed.id != *id {
            return Err(invalid(NO_NEW_ID));
        }
        authorize().await?;
        self.current(params).await?;
        let key = self.hold(Pending {
            path,
            id: id.clone(),
            origin: None,
            catalog: snapshot.catalog_revision.clone(),
            generation: snapshot.generation.clone(),
        });
        Ok(TemplateCreateResult { key, path: shown, text })
    }

    /// A new template's folder (#1379) must already exist: a real directory inside the
    /// configuration directory by path component, reached without a symlink. Nothing here makes
    /// a folder; creating one waits for a directory primitive anchored to a verified identity.
    async fn existing_folder(&self, path: &str) -> Result<()> {
        let relative = node_path::relative(&node_path::resolve(&[self.base_dir()]), path);
        if relative.is_empty() || !stays_inside(&relative) {
            return Err(invalid(
                "A new template must be saved inside the configuration directory.",
            ));
        }
        let folder = node_path::dirname(path);
        let shown = self.display(folder);
        match if_present(fs::lstat(folder).await.map_err(Into::into))? {
            Some(stat) if stat.is_symbolic_link() => Err(invalid(format!(
                "The folder {shown}/ is a symlink. Choose an id in a real folder of the workspace."
            ))),
            Some(stat) if !stat.is_directory() => Err(invalid(format!("{shown} is a file, not a folder."))),
            Some(_) => self.writable(path).await,
            None => Err(invalid(format!(
                "The folder {shown}/ does not exist. Create it in the workspace first, or choose an id that does \
                 not need it."
            ))),
        }
    }
}

/// Whether anything is at a path whose folder is there.
async fn anything_at(path: &str) -> Result<bool> {
    match fs::lstat(path).await {
        Ok(_) => Ok(true),
        Err(error) if error.is("ENOENT") => Ok(false),
        Err(error) => Err(error.into()),
    }
}
