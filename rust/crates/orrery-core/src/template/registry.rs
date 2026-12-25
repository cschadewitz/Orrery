//! Prompt templates are markdown files with front matter:
//!
//! ```text
//! ---
//! id: sdlc/design
//! name: Design stage
//! requires: [intent]        # artifact kinds the template expects in context
//! produces: spec            # documentation only
//! ---
//! You are the design agent ...
//! ```

use indexmap::{IndexMap, IndexSet};
use orrery_base::{ErrorCode, JsonObject, OrreryError};
use orrery_js::string::{compare, trim};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::util::frontmatter::parse_front_matter;

fn first_version() -> String {
    "1".to_owned()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PromptTemplate {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default = "first_version")]
    pub version: String,
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub produces: Option<String>,
    pub body: String,
    #[serde(default)]
    pub meta: JsonObject,
}

pub fn parse_prompt_template(text: &str, fallback_id: Option<&str>) -> Result<PromptTemplate, OrreryError> {
    let doc = parse_front_matter(text)?;
    let mut meta = doc.data;
    let mut take = |name: &str| meta.shift_remove(name);
    let id = take("id").filter(|id| !id.is_null());
    let mut fields = JsonObject::new();
    let wanted = id.clone().or_else(|| fallback_id.map(Value::from));
    for (name, value) in [("id", wanted)]
        .into_iter()
        .chain(["name", "description", "version", "requires", "produces"].map(|name| (name, take(name))))
    {
        if let Some(value) = value {
            fields.insert(name.to_owned(), value);
        }
    }
    fields.insert("body".to_owned(), trim(&doc.body).into());
    fields.insert("meta".to_owned(), Value::Object(meta));
    orrery_js::json::from_value(Value::Object(fields)).map_err(|error| {
        let name = match &id {
            Some(Value::String(id)) => id,
            _ => fallback_id.unwrap_or("[invalid id]"),
        };
        OrreryError::new(ErrorCode::TemplateRender, format!("invalid template {name}: {error}"))
    })
}

#[derive(Clone, Debug, Default)]
pub struct TemplateRegistry {
    templates: IndexMap<String, PromptTemplate>,
}

impl TemplateRegistry {
    pub fn register(&mut self, template: PromptTemplate) -> &mut Self {
        self.templates.insert(template.id.clone(), template);
        self
    }

    pub fn register_source(&mut self, text: &str, fallback_id: Option<&str>) -> Result<PromptTemplate, OrreryError> {
        let template = parse_prompt_template(text, fallback_id)?;
        self.register(template.clone());
        Ok(template)
    }

    pub fn has(&self, id: &str) -> bool {
        self.templates.contains_key(id)
    }

    /// A template by id.
    pub fn get(&self, id: &str) -> Result<&PromptTemplate, OrreryError> {
        self.get_in_pack(id, None)
    }

    /// A template by id. With a `pack` (#191) it tries `<pack>/<id>` first and falls back to `<id>`,
    /// so a pack overriding two templates inherits every other one from the base set.
    pub fn get_in_pack(&self, id: &str, pack: Option<&str>) -> Result<&PromptTemplate, OrreryError> {
        pack.filter(|pack| !pack.is_empty())
            .and_then(|pack| self.templates.get(&format!("{pack}/{id}")))
            .or_else(|| self.templates.get(id))
            .ok_or_else(|| {
                let known: Vec<&String> = self.templates.keys().collect();
                OrreryError::new(ErrorCode::TemplateNotFound, format!("template '{id}' not registered"))
                    .with_details(json!({ "known": known }))
            })
    }

    /// The base template ids a pack overrides: every `X` for which both `X` and `<pack>/X` are
    /// registered. Empty for a pack that does not exist or overrides nothing.
    pub fn pack_overrides(&self, pack: &str) -> Vec<String> {
        let mut ids: Vec<String> = self
            .templates
            .keys()
            .filter_map(|id| id.strip_prefix(pack)?.strip_prefix('/'))
            .filter(|base| self.has(base))
            .map(str::to_owned)
            .collect();
        ids.sort_by(|a, b| compare(a, b));
        ids
    }

    /// Template packs present: first path segments that override some base template, sorted.
    pub fn packs(&self) -> Vec<String> {
        let heads: IndexSet<&str> = self
            .templates
            .keys()
            .filter_map(|id| id.split_once('/').map(|(head, _)| head))
            .collect();
        let mut packs: Vec<String> = heads
            .into_iter()
            .filter(|head| !self.pack_overrides(head).is_empty())
            .map(str::to_owned)
            .collect();
        packs.sort_by(|a, b| compare(a, b));
        packs
    }

    pub fn find(&self, id: &str) -> Option<&PromptTemplate> {
        self.templates.get(id)
    }

    pub fn list(&self) -> impl ExactSizeIterator<Item = &PromptTemplate> {
        self.templates.values()
    }

    /// The body of a template, for `render_template`'s `partials` option.
    pub fn partial(&self, name: &str) -> Option<String> {
        self.templates.get(name).map(|template| template.body.clone())
    }
}
