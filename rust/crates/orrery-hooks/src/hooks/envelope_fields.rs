//! Hooks (#1936, experimental flag `hooks`; docs/hooks.md): what building an envelope does to each
//! value a lifecycle event carries. The walk follows the contract's own schema, so every field is
//! treated by what the contract says it is, and a field the contract gains later is never passed
//! on untreated:
//!
//! - **Free strings** (ids, names, labels, the run's and the step's context) pass the run's secret
//!   redaction. Fixed vocabulary (enum and literal values), numbers and booleans are Orrery's own
//!   words and counts, not text from the run, and stay as they are, so redaction can never turn a
//!   valid value into one the contract refuses.
//! - **Text fields** (`HOOK_TEXT_SCHEMA`) are redacted whole, then cut to `HOOK_LIMITS.text_chars`
//!   (the run log's bound) without splitting a character. `length` is the redacted text's length,
//!   plus whatever the event's producer had already cut, so a secret's own length never shows. A
//!   field whose `text` is shorter than its `length` is listed in `limits.truncated`.
//! - **Content** (`HOOK_CONTENT_SCHEMA`: a prompt, a tool's output, a memory note) is redacted, then
//!   given as its length and `sha256:` digest, both computed here from the redacted text, so the
//!   digest says nothing about a secret value. The text itself goes with it only under
//!   `payload: full`. A length and digest the event's producer gave are never passed on: the
//!   builder cannot tell what text they were taken from, so it cannot say they are redacted.
//!   Content the event carries without its text is therefore left out, and its path listed in
//!   `limits.truncated`, where the contract lets it be absent (`tool.post`'s `output`); where the
//!   contract requires it (`prompt.pre`'s `prompt`, `memory.admitting`'s `text`), building fails,
//!   since a producer that has the content in hand has to hand over its text.
//! - **Paths** (`payload.paths`) become workspace-relative, by the rule the permission policy
//!   matches paths with (`workspace_relative_path`), and a path outside the workspace becomes
//!   `<outside>` unless `payload: full`, where it is kept, normalised to `/`. Then they are
//!   redacted like any free string. For an agent on another host (an SSH host, #1947) the workspace
//!   is the one there, and a path outside it is `<outside>` whatever the payload mode: that host's
//!   own layout never reaches a hook.
//!
//! Along the way it notes every value the envelope's size bound may later leave out whole
//! (`envelope_bounds`). It reads no clock, no file and no environment.

use std::fmt;

use orrery_base::{Json, JsonObject, OrreryError, Result};
use orrery_core::hooks::HOOK_LIMITS;
use orrery_js::{json, string};
use orrery_model::permission::{normalize_permission_path, workspace_relative_path};
use orrery_model::{HOOK_CONTENT_SCHEMA, HOOK_OUTSIDE_PATH, HOOK_TEXT_SCHEMA};
use orrery_schema::{Kind, Schema, Segment};
use orrery_sys::crypto::sha256_hex;

/// The fields that hold paths: `tool.pre`'s and `permission.request`'s `paths`.
const PATH_LISTS: [&str; 1] = ["payload.paths"];

/// Where a value is in the envelope. It reads as `payload.options[3].label`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FieldPath(Vec<Segment>);

impl FieldPath {
    /// A field of the envelope itself.
    pub(super) fn new(field: &str) -> Self {
        FieldPath(vec![Segment::Key(field.to_owned())])
    }

    fn key(&self, key: &str) -> Self {
        self.with(Segment::Key(key.to_owned()))
    }

    fn index(&self, index: usize) -> Self {
        self.with(Segment::Index(index))
    }

    fn with(&self, segment: Segment) -> Self {
        let mut segments = self.0.clone();
        segments.push(segment);
        FieldPath(segments)
    }

    fn in_a_list(&self) -> bool {
        self.0.iter().any(|segment| matches!(segment, Segment::Index(_)))
    }

    /// The value here in `envelope`, unless something above it has been left out.
    pub(super) fn find_mut<'a>(&self, envelope: &'a mut Json) -> Option<&'a mut Json> {
        self.0.iter().try_fold(envelope, |at, segment| match segment {
            Segment::Key(key) => at.get_mut(key.as_str()),
            Segment::Index(index) => at.get_mut(*index),
        })
    }
}

impl fmt::Display for FieldPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (at, segment) in self.0.iter().enumerate() {
            match segment {
                Segment::Key(key) if at == 0 => f.write_str(key)?,
                Segment::Key(key) => write!(f, ".{key}")?,
                Segment::Index(index) => write!(f, "[{index}]")?,
            }
        }
        Ok(())
    }
}

/// What kind of value the size bound may leave out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OmissibleKind {
    /// Content text, present only under `payload: full`. Left out, the length and digest remain.
    Content,
    /// A text field. Left out, its text is empty and its length remains.
    Text,
    /// A list. Cut, it keeps a prefix of its items and says which items were left out.
    List,
}

/// A value the envelope's size bound may leave out whole, found while the fields were prepared.
#[derive(Debug, Clone)]
pub(super) struct Omissible {
    pub kind: OmissibleKind,
    pub path: FieldPath,
}

/// Prepares an envelope's fields, and notes what it cut and what the size bound may leave out.
pub(super) struct FieldWalk<'a> {
    /// The hook's `payload: full`.
    pub full: bool,
    /// The workspace's root, absolute.
    pub workspace_root: &'a str,
    /// The paths are on another host than the daemon's (#1947): one outside the workspace is never kept.
    pub remote_paths: bool,
    /// The run's secret redaction for one string; the identity for an event outside any run.
    pub redact: &'a dyn Fn(&str) -> String,
    /// Paths of the text fields cut to their bound, in the order they were met.
    pub truncated: Vec<String>,
    /// Values the size bound may leave out whole, in the order they were met.
    pub omissible: Vec<Omissible>,
}

/// `text` cut to `max` characters, never leaving half of a surrogate pair at the end.
pub(super) fn cut_text(text: &str, max: usize) -> String {
    if string::len(text) <= max {
        return text.to_owned();
    }
    let kept = string::slice(text, 0, Some(max as isize));
    match string::char_code_at(&kept, max.wrapping_sub(1)) {
        Some(0xd800..=0xdbff) => string::slice(&kept, 0, Some(-1)),
        _ => kept,
    }
}

impl FieldWalk<'_> {
    /// `value` as the envelope carries it at `path`, by what `schema` says it is; `None` for a member
    /// the envelope leaves out. A value whose shape is not the schema's is passed on unchanged for the
    /// envelope's validation to refuse; a key the schema does not list is passed on for the same
    /// reason, never dropped.
    pub(super) fn field(&mut self, value: &Json, schema: &Schema, path: &FieldPath) -> Result<Option<Json>> {
        if schema.is(&HOOK_TEXT_SCHEMA) {
            return Ok(Some(self.text(value, path)));
        }
        if schema.is(&HOOK_CONTENT_SCHEMA) {
            return self.content(value, path, false);
        }
        let prepared = match &schema.node().kind {
            Kind::Optional(inner) if inner.is(&HOOK_CONTENT_SCHEMA) => return self.content(value, path, true),
            Kind::Optional(inner) => return self.field(value, inner, path),
            Kind::Object(object) => {
                let Some(members) = value.as_object() else {
                    return Ok(Some(value.clone()));
                };
                let mut out = JsonObject::new();
                for (key, member) in members {
                    let at = path.key(key);
                    let prepared = if PATH_LISTS.contains(&at.to_string().as_str()) {
                        Some(self.paths(member, &at))
                    } else {
                        match object.field(key) {
                            Some(child) => self.field(member, child, &at)?,
                            None => Some(member.clone()),
                        }
                    };
                    if let Some(prepared) = prepared {
                        out.insert(key.clone(), prepared);
                    }
                }
                Json::Object(out)
            }
            Kind::Array(element) => {
                let Some(items) = value.as_array() else {
                    return Ok(Some(value.clone()));
                };
                let mut list = Vec::with_capacity(items.len());
                for (index, item) in items.iter().enumerate() {
                    // Only content may be left out, and the contract has none in a list.
                    list.push(self.field(item, element, &path.index(index))?.unwrap_or_default());
                }
                self.note_list(path);
                Json::Array(list)
            }
            Kind::String => match value.as_str() {
                Some(text) => Json::String((self.redact)(text)),
                None => value.clone(),
            },
            Kind::Enum(_) | Kind::Literal(_) | Kind::Number | Kind::Boolean => value.clone(),
            other => {
                let kind = kind_name(other);
                let message = format!("the hook envelope builder has no rule for a {kind} field ({path})");
                return Err(OrreryError::new("INTERNAL", message));
            }
        };
        Ok(Some(prepared))
    }

    fn note(&mut self, kind: OmissibleKind, path: &FieldPath) {
        self.omissible.push(Omissible {
            kind,
            path: path.clone(),
        });
    }

    /// A list the size bound may cut. A list inside a list's item goes with its item, so only top lists.
    fn note_list(&mut self, path: &FieldPath) {
        if !path.in_a_list() {
            self.note(OmissibleKind::List, path);
        }
    }

    fn text(&mut self, value: &Json, path: &FieldPath) -> Json {
        let (Some(members), Some(given), Some(length)) =
            (value.as_object(), value["text"].as_str(), value["length"].as_f64())
        else {
            return value.clone();
        };
        let redacted = (self.redact)(given);
        // Characters the event's producer had already cut: they are still part of the original.
        let already_cut = (length - string::len(given) as f64).max(0.0);
        let text = cut_text(&redacted, HOOK_LIMITS.text_chars);
        let length = string::len(&redacted) as f64 + already_cut;
        if (string::len(&text) as f64) < length {
            self.truncated.push(path.to_string());
        }
        if !text.is_empty() {
            self.note(OmissibleKind::Text, path);
        }
        let mut out = members.clone();
        out.insert("text".to_owned(), Json::String(text));
        out.insert("length".to_owned(), json::number(length));
        Json::Object(out)
    }

    /// Content as the envelope carries it: the length and digest of its redacted text, computed here,
    /// and the text under `payload: full`. Without its text there is nothing to compute them from, and
    /// a producer's own length and digest are never passed on: optional content is left out (`None`,
    /// listed in `limits.truncated`), required content is a producer's fault.
    fn content(&mut self, value: &Json, path: &FieldPath, optional: bool) -> Result<Option<Json>> {
        let Some(members) = value.as_object() else {
            return Ok(Some(value.clone()));
        };
        let Some(raw) = value["text"].as_str() else {
            if !optional {
                return Err(OrreryError::new(
                    "INTERNAL",
                    format!(
                        "the hook envelope builder needs the text of {path} to redact and digest it; a length and digest alone are not passed on"
                    ),
                ));
            }
            self.truncated.push(path.to_string());
            return Ok(None);
        };
        let text = (self.redact)(raw);
        let digest = format!("sha256:{}", sha256_hex(string::to_utf8(&text).as_bytes()));
        let mut out = members.clone();
        out.insert("length".to_owned(), json::to_value(&string::len(&text)));
        out.insert("digest".to_owned(), Json::String(digest));
        if self.full {
            out.insert("text".to_owned(), Json::String(text));
            self.note(OmissibleKind::Content, path);
        } else {
            out.remove("text");
        }
        Ok(Some(Json::Object(out)))
    }

    fn paths(&mut self, value: &Json, path: &FieldPath) -> Json {
        let Some(items) = value.as_array() else {
            return value.clone();
        };
        let list = items.iter().map(|item| match item.as_str() {
            Some(path) => Json::String(self.path(path)),
            None => item.clone(),
        });
        let list = list.collect();
        self.note_list(path);
        Json::Array(list)
    }

    /// One path as a hook sees it: workspace-relative, `<outside>`, or (with `payload: full`) whole.
    fn path(&self, path: &str) -> String {
        match workspace_relative_path(path, Some(self.workspace_root)) {
            Some(relative) if relative.is_empty() => (self.redact)("."),
            Some(relative) => (self.redact)(&relative),
            None if self.full && !self.remote_paths => (self.redact)(&normalize_permission_path(path)),
            None => HOOK_OUTSIDE_PATH.to_owned(),
        }
    }
}

/// What Zod calls this kind of schema, for the kinds the walk has no rule for.
fn kind_name(kind: &Kind) -> &'static str {
    match kind {
        Kind::String => "string",
        Kind::Number => "number",
        Kind::Boolean => "boolean",
        Kind::Null => "null",
        Kind::Undefined => "undefined",
        Kind::Unknown => "unknown",
        Kind::Never => "never",
        Kind::Custom => "custom",
        Kind::Literal(_) => "literal",
        Kind::Enum(_) => "enum",
        Kind::Array(_) => "array",
        Kind::Object(_) => "object",
        Kind::Record { .. } => "record",
        Kind::Union(_) | Kind::OneOf(_) | Kind::Tagged { .. } => "union",
        Kind::Both(..) => "intersection",
        Kind::Tuple { .. } => "tuple",
        Kind::Optional(_) => "optional",
        Kind::NonOptional(_) => "nonoptional",
        Kind::Nullable(_) => "nullable",
        Kind::Default { .. } => "default",
        Kind::Pipe(..) => "pipe",
        Kind::Transform(_) => "transform",
        Kind::Lazy(_) => "lazy",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orrery_base::json;
    use orrery_schema::Node;
    use pretty_assertions::assert_eq;

    #[test]
    fn never_leaves_half_a_character_at_the_cut() {
        assert_eq!(cut_text("ab😀c", 3), "ab");
        assert_eq!(cut_text("ab😀c", 4), "ab😀");
        assert_eq!(cut_text("ab", 2), "ab");
    }

    #[test]
    fn has_no_rule_for_a_kind_of_field_the_contract_does_not_use() {
        let redact = |text: &str| text.to_owned();
        let mut walk = FieldWalk {
            full: false,
            workspace_root: "/w",
            remote_paths: false,
            redact: &redact,
            truncated: Vec::new(),
            omissible: Vec::new(),
        };
        let schema = Schema::build(Node::new(Kind::Unknown));
        let error = walk
            .field(&json!("x"), &schema, &FieldPath::new("payload").key("new"))
            .unwrap_err();
        assert_eq!(error.code(), "INTERNAL");
        assert_eq!(
            error.message(),
            "the hook envelope builder has no rule for a unknown field (payload.new)"
        );
    }
}
