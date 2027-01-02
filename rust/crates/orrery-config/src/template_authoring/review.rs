//! What saving a source would do to the catalog.

use orrery_base::{Result, json};
use orrery_core::util::hash::sha256;
use orrery_js::json as js;
use orrery_js::string::locale_compare;
use orrery_protocol::generated::templates::{TemplateDiagnosticCode as Code, TemplateSourceReviewCompatibility};
use orrery_protocol::{TemplateDiagnostic, TemplateSourceCandidate, TemplateSourceReview};

use super::catalog::{Loaded, Source, about, catalog_diagnostics, dependencies, without_standing};
use super::{Pending, Templates};
use crate::Check;
use crate::refusals::stale;

/// A source as the catalog would have it once it is saved.
pub(super) struct Candidate {
    /// Every source, this one among them.
    pub sources: Vec<Source>,
    pub path: String,
    pub revision: String,
    /// Its file is there already.
    pub saved: bool,
    /// Everything that is wrong in the catalog, also what was there before.
    pub errors: Vec<TemplateDiagnostic>,
    pub review: TemplateSourceReview,
}

/// What a candidate replaces: a source that is saved, or one that is held until it is.
enum Base<'a> {
    Saved(&'a Source),
    Held(Pending),
}

impl Templates {
    pub(super) async fn validate(
        &self,
        candidate: &TemplateSourceCandidate,
        authorize: &Check,
    ) -> Result<TemplateSourceReview> {
        authorize().await?;
        let loaded = self.current(candidate).await?;
        let review = self.candidate(&loaded, candidate)?.review;
        authorize().await?;
        self.current(candidate).await?;
        Ok(review)
    }

    pub(super) fn candidate(&self, loaded: &Loaded, candidate: &TemplateSourceCandidate) -> Result<Candidate> {
        loaded.fence(candidate)?;
        let base = match loaded.source(&candidate.key) {
            Some(existing) => Base::Saved(existing),
            None => Base::Held(self.held(loaded, &candidate.key)?),
        };
        let (path, revision) = match &base {
            Base::Saved(existing) => (existing.path.clone(), existing.revision.clone()),
            Base::Held(pending) => (pending.path.clone(), sha256("")),
        };
        if candidate.expected_source_revision != revision {
            return Err(stale("Prompt template changed since it was read."));
        }
        let source = Source::new(candidate.key.clone(), path.clone(), candidate.text.clone());
        let revision = source.revision.clone();
        let others = loaded.sources.iter().filter(|source| source.key != candidate.key);
        let mut sources: Vec<Source> = others.cloned().collect();
        sources.push(source);
        let by_path = |a: &Source, b: &Source| locale_compare(&a.path, &b.path);
        sources.sort_by(by_path);
        let display = |path: &str| self.display(path);
        let all = catalog_diagnostics(&mut sources, &loaded.workflows, &display, Some(&candidate.key));
        let mut before = loaded.sources.clone();
        before.sort_by(by_path);
        let mut standing = catalog_diagnostics(&mut before, &loaded.workflows, &display, None);

        let source = sources.iter().find(|source| source.key == candidate.key);
        let source = source.expect("the candidate is one of the sources");
        // A workflow that is broken already may also use the ID that this edit takes away.
        if matches!(&base, Base::Saved(existing) if existing.id().is_some() && existing.id() != source.id()) {
            standing.retain(|error| error.key.is_some());
        }
        // What a workflow that does not parse uses is unknown, so it stops every edit.
        let kept = loaded.snapshot.errors.iter();
        let mut errors: Vec<_> = kept
            .filter(|error| error.key.as_ref().is_none_or(String::is_empty) && error.code != Code::Reference)
            .cloned()
            .collect();
        errors.extend(without_standing(&all, standing, &dependencies(&source.key, &sources)));
        if let Base::Held(pending) = &base
            && source.id() != Some(&pending.id)
        {
            let message = match &pending.origin {
                None => format!(
                    "Keep the template ID {} this template was created with, or create it again under another ID.",
                    pending.id
                ),
                Some(_) => "Keep the service-derived variant ID or recreate this variant.".to_owned(),
            };
            errors.push(about(source, Code::Invalid, message));
        }
        let review = TemplateSourceReview {
            candidate_revision: sha256(&js::stringify(&json!([
                loaded.snapshot.catalog_revision,
                candidate.key,
                revision
            ]))),
            compatibility: if errors.is_empty() {
                TemplateSourceReviewCompatibility::Compatible
            } else {
                TemplateSourceReviewCompatibility::Incompatible
            },
            changes: self.changes(&base, source),
            errors,
        };
        Ok(Candidate {
            path,
            revision,
            saved: matches!(base, Base::Saved(_)),
            errors: all,
            review,
            sources,
        })
    }

    /// The pending source of a key, while what it was made from is still what is there.
    fn held(&self, loaded: &Loaded, key: &str) -> Result<Pending> {
        let pending = self.pending.borrow().get(key).cloned();
        let of_variant = pending.as_ref().is_some_and(|pending| pending.origin.is_some());
        let current = pending.filter(|pending| {
            pending.catalog == loaded.snapshot.catalog_revision
                && pending.generation == loaded.snapshot.generation
                && pending.origin.as_ref().is_none_or(|origin| {
                    loaded
                        .source(&origin.key)
                        .is_some_and(|source| source.revision == origin.revision)
                })
        });
        current.ok_or_else(|| {
            stale(if of_variant {
                "Source identity is unavailable. Recreate the variant from current source."
            } else {
                "The new prompt template is no longer current. Create it again from the current catalog."
            })
        })
    }

    /// What is different, in fixed prose: the review never repeats the source's values.
    fn changes(&self, base: &Base<'_>, source: &Source) -> Vec<String> {
        let (first, before) = match base {
            Base::Saved(existing) => (
                "One existing source will be saved.".to_owned(),
                existing.template.as_ref(),
            ),
            Base::Held(pending) => {
                let what = match &pending.origin {
                    None => format!(
                        "One new prompt template will be created at {}.",
                        self.display(&source.path)
                    ),
                    Some(_) => "One pack variant source will be created.".to_owned(),
                };
                (what, None)
            }
        };
        let after = source.template.as_ref();
        let mut changes = vec![first];
        if before.map(|template| &template.body) != after.map(|template| &template.body) {
            changes.push("Prompt template body changed; values are withheld from this review.".to_owned());
        }
        if before.map(|template| &template.version) != after.map(|template| &template.version) {
            changes.push("Version metadata changed; the label is not immutable lookup identity.".to_owned());
        }
        if before.map(|template| &template.requires) != after.map(|template| &template.requires) {
            changes.push("Declared context requirements changed.".to_owned());
        }
        if before.map(|template| js::stringify(&template.meta)) != after.map(|template| js::stringify(&template.meta))
            || before.and_then(|template| template.produces.as_ref())
                != after.and_then(|template| template.produces.as_ref())
        {
            changes.push("Metadata or produced-artifact declaration changed; values are withheld.".to_owned());
        }
        changes
    }
}
