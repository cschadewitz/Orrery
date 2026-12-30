//! Rendering a template with fixtures, and with nothing else.

use std::cell::RefCell;

use orrery_base::{Json, JsonObject, Result, json};
use orrery_core::expr::JsValue;
use orrery_core::template::{RenderOptions, TEMPLATE_AUTHORING_BOUNDS, TemplateRegistry, render_template};
use orrery_js::json as js;
use orrery_js::{regexp, string};
use orrery_protocol::generated::templates::TemplatePreviewParamsFixtures;
use orrery_protocol::{TemplatePreview, TemplatePreviewParams};

use super::Templates;
use crate::Check;
use crate::refusals::invalid;

/// The most text the fixtures may be, and the most that a preview may be.
const MAX_PREVIEW: usize = 262_144;
/// How much of the renderer's reason is repeated.
const MAX_REASON: isize = 500;

impl Templates {
    pub(super) async fn preview(&self, params: &TemplatePreviewParams, authorize: &Check) -> Result<TemplatePreview> {
        authorize().await?;
        let loaded = self.current(params).await?;
        let candidate = match &params.candidate {
            Some(candidate) => Some(self.candidate(&loaded, candidate)?),
            None => None,
        };
        let (sources, errors) = match candidate {
            Some(candidate) => (candidate.sources, candidate.review.errors),
            None => (loaded.sources, loaded.snapshot.errors),
        };
        if !errors.is_empty() {
            return Err(invalid("Resolve template validation errors before preview."));
        }
        let mut registry = TemplateRegistry::default();
        for template in sources.into_iter().filter_map(|source| source.template) {
            registry.register(template);
        }
        let Ok(template) = registry.get_in_pack(&params.id, params.pack.as_deref()) else {
            return Err(invalid("Choose a registered template ID before preview."));
        };
        if string::len(&js::stringify(&params.fixtures)) > MAX_PREVIEW {
            return Err(invalid("Preview fixtures exceed the authoring bound."));
        }
        let config = loaded.view.config.parsed.as_ref().unwrap_or(&Json::Null);
        let partial_ids = RefCell::new(Vec::new());
        let partials = |id: &str| {
            let mut used = partial_ids.borrow_mut();
            if !used.iter().any(|used| used == id) {
                used.push(id.to_owned());
            }
            registry.partial(id)
        };
        let options = RenderOptions {
            partials: Some(&partials),
            max_output_length: Some(TEMPLATE_AUTHORING_BOUNDS.max_output_length),
            max_operations: Some(TEMPLATE_AUTHORING_BOUNDS.max_operations),
            ..RenderOptions::default()
        };
        let text = render_template(&template.body, &context(&params.fixtures), &options).map_err(|error| {
            // The renderer's own reason (#1380): an expression it cannot read, a missing partial, a
            // bound it hit. It names template text and paths, never fixture values, and is redacted as
            // the rendered text is.
            let reason = if error.is_orrery() {
                redacted(string::slice(error.message(), 0, Some(MAX_REASON)), config)
            } else {
                "the template could not be rendered".to_owned()
            };
            invalid(format!("Preview could not render: {reason}"))
        })?;
        if string::len(&text) > MAX_PREVIEW {
            return Err(invalid("Rendered prompt exceeds the preview bound."));
        }
        authorize().await?;
        self.current(params).await?;
        Ok(TemplatePreview {
            requested_id: params.id.clone(),
            resolved_id: template.id.clone(),
            fallback: params.pack.is_some() && template.id == params.id,
            text: redacted(text, config),
            partial_ids: partial_ids.take(),
        })
    }
}

/// What the template can read. Values cannot replace artifact fixtures, and there is no environment,
/// path, secret or agent resolver here.
fn context(fixtures: &TemplatePreviewParamsFixtures) -> JsValue {
    let artifacts = fixtures.artifacts.iter();
    let artifacts: JsonObject = artifacts
        .map(|(id, content)| (id.clone(), json!({ "content": content })))
        .collect();
    let values = fixtures
        .values
        .iter()
        .map(|(name, value)| (name.clone(), value.clone()));
    let mut context: JsonObject = values.collect();
    context.insert("artifacts".to_owned(), artifacts.into());
    JsValue::from(&context)
}

/// Preview only: preserve source bytes, never resolve secrets, withhold identifiable literal credentials.
fn redacted(text: impl Into<String>, config: &Json) -> String {
    const WITHHELD: &str = "[REDACTED]";
    let mut credentials = Vec::new();
    find_credentials(config, false, &mut credentials);
    credentials.sort_by_key(|credential| std::cmp::Reverse(string::len(credential)));
    let text = credentials
        .into_iter()
        .fold(text.into(), |text, credential| text.replace(credential, WITHHELD));
    regexp!(
        r"(?:sk-(?:proj-)?[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9_]{16,}|github_pat_[A-Za-z0-9_]{16,}|xox[baprs]-[A-Za-z0-9-]{10,}|eyJ[A-Za-z0-9_-]+\.eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+)",
        "g"
    )
    .replace(&text, WITHHELD)
}

/// Every text in the configuration under a name that says it is a credential.
fn find_credentials<'a>(value: &'a Json, sensitive: bool, found: &mut Vec<&'a str>) {
    match value {
        Json::String(text) if sensitive && !text.is_empty() && !found.contains(&&**text) => found.push(text),
        Json::Array(items) => items.iter().for_each(|item| find_credentials(item, sensitive, found)),
        // Of an object with a class, such as a date, no field is a text.
        Json::Object(fields) if js::Exotic::of(value).is_none() => {
            for (key, item) in fields {
                let named = regexp!(r"(?:token|secret|password|credential|api[_-]?key|authorization)", "i");
                find_credentials(item, sensitive || named.test(key), found);
            }
        }
        _ => {}
    }
}
