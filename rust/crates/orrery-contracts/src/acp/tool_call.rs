//! Tool calls: ordered JSON objects with typed readers.
//!
//! In TypeScript a tool call is an object literal that is spread, stored and stringified as it
//! stands. The order of its keys and the difference between `null` and absent both reach the
//! event log, so neither may be lost here. [`with`](ToolCallUpdate::with) is JavaScript's
//! `{ ...call, key: value }`: an existing key keeps its place, a new one goes last.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::Meta;

/// `ToolCall` and `ToolCallUpdate`: one tool call, or what changed about it.
///
/// `ToolCall` only adds that `title` is there, so both are this type.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ToolCallUpdate(pub Map<String, Value>);

/// See [`ToolCallUpdate`].
pub type ToolCall = ToolCallUpdate;

fn text<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    object.get(key).and_then(Value::as_str)
}

impl ToolCallUpdate {
    /// `{ toolCallId }`, to be extended in the order the TypeScript literal has.
    pub fn new(tool_call_id: impl Into<String>) -> Self {
        let mut object = Map::new();
        object.insert("toolCallId".into(), Value::String(tool_call_id.into()));
        Self(object)
    }

    /// `{ ...self, [key]: value }`.
    #[must_use]
    pub fn with(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.0.insert(key.to_owned(), value.into());
        self
    }

    /// `{ ...self, ...(value === undefined ? {} : { [key]: value }) }`.
    #[must_use]
    pub fn with_opt(self, key: &str, value: Option<impl Into<Value>>) -> Self {
        match value {
            Some(value) => self.with(key, value),
            None => self,
        }
    }

    #[must_use]
    pub fn with_id(self, tool_call_id: impl Into<String>) -> Self {
        self.with("toolCallId", tool_call_id.into())
    }

    #[must_use]
    pub fn with_title(self, title: impl Into<String>) -> Self {
        self.with("title", title.into())
    }

    /// `kind`: an ACP `ToolKind`, though every route may put its own word there.
    #[must_use]
    pub fn with_kind(self, kind: impl Into<String>) -> Self {
        self.with("kind", kind.into())
    }

    #[must_use]
    pub fn with_status(self, status: impl Into<String>) -> Self {
        self.with("status", status.into())
    }

    #[must_use]
    pub fn with_content(self, content: Vec<ToolCallContent>) -> Self {
        self.with(
            "content",
            Value::Array(content.into_iter().map(|c| Value::Object(c.0)).collect()),
        )
    }

    /// `locations: paths.map((path) => ({ path }))`.
    #[must_use]
    pub fn with_locations<P: Into<String>>(self, paths: impl IntoIterator<Item = P>) -> Self {
        self.with(
            "locations",
            Value::Array(paths.into_iter().map(|p| json!({ "path": p.into() })).collect()),
        )
    }

    #[must_use]
    pub fn with_raw_input(self, input: impl Into<Value>) -> Self {
        self.with("rawInput", input)
    }

    #[must_use]
    pub fn with_raw_output(self, output: impl Into<Value>) -> Self {
        self.with("rawOutput", output)
    }

    #[must_use]
    pub fn with_meta(self, meta: Meta) -> Self {
        self.with("_meta", Value::Object(meta))
    }

    /// The call's id; empty when it has none, which only an unchecked object can.
    pub fn tool_call_id(&self) -> &str {
        text(&self.0, "toolCallId").unwrap_or_default()
    }

    pub fn title(&self) -> Option<&str> {
        text(&self.0, "title")
    }

    /// `read`, `edit`, `delete`, `move`, `search`, `execute`, `think`, `fetch`, `switch_mode` or
    /// `other` from an agent; advice, not a checked fact.
    pub fn kind(&self) -> Option<&str> {
        text(&self.0, "kind")
    }

    /// `pending`, `in_progress`, `completed` or `failed`.
    pub fn status(&self) -> Option<&str> {
        text(&self.0, "status")
    }

    /// The agent's own name for the tool.
    pub fn name(&self) -> Option<&str> {
        text(&self.0, "name")
    }

    /// `content ?? undefined`, as the JSON it is.
    pub fn content(&self) -> Option<&Vec<Value>> {
        self.0.get("content").and_then(Value::as_array)
    }

    /// `(locations ?? []).map((l) => l.path)`.
    pub fn location_paths(&self) -> Vec<&str> {
        self.locations().map_or_else(Vec::new, |all| {
            all.iter()
                .filter_map(|l| l.get("path").and_then(Value::as_str))
                .collect()
        })
    }

    /// `locations ?? undefined`, as the JSON it is.
    pub fn locations(&self) -> Option<&Vec<Value>> {
        self.0.get("locations").and_then(Value::as_array)
    }

    /// `rawInput`: `None` only when it is absent. An explicit `null` is `Some(Value::Null)`.
    pub fn raw_input(&self) -> Option<&Value> {
        self.0.get("rawInput")
    }

    /// `rawOutput`: `None` only when it is absent. An explicit `null` is `Some(Value::Null)`.
    pub fn raw_output(&self) -> Option<&Value> {
        self.0.get("rawOutput")
    }

    pub fn meta(&self) -> Option<&Meta> {
        self.0.get("_meta").and_then(Value::as_object)
    }
}

impl From<Map<String, Value>> for ToolCallUpdate {
    fn from(object: Map<String, Value>) -> Self {
        Self(object)
    }
}

impl From<ToolCallUpdate> for Value {
    fn from(call: ToolCallUpdate) -> Self {
        Value::Object(call.0)
    }
}

/// `ToolCallContent`: one piece of what a tool call shows, kept as the JSON it is, because its
/// text is what the event log stores as the call's result.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ToolCallContent(pub Map<String, Value>);

impl ToolCallContent {
    /// `{ type: "content", content }`, with a content block.
    pub fn block(content: Value) -> Self {
        let mut object = Map::new();
        object.insert("type".into(), "content".into());
        object.insert("content".into(), content);
        ToolCallContent(object)
    }

    /// `{ type: "content", content: { type: "text", text } }`.
    pub fn text(text: impl Into<String>) -> Self {
        Self::block(json!({ "type": "text", "text": text.into() }))
    }

    /// `{ type: "diff", path, oldText, newText }`; `None` writes `oldText: null`, a new file.
    pub fn diff(path: impl Into<String>, old_text: Option<String>, new_text: impl Into<String>) -> Self {
        let mut object = Map::new();
        object.insert("type".into(), "diff".into());
        object.insert("path".into(), Value::String(path.into()));
        object.insert("oldText".into(), old_text.map_or(Value::Null, Value::String));
        object.insert("newText".into(), Value::String(new_text.into()));
        Self(object)
    }
}

impl From<ToolCallContent> for Value {
    fn from(content: ToolCallContent) -> Self {
        Value::Object(content.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spread_keeps_the_place_of_a_key_it_replaces() {
        let call = ToolCallUpdate::new("c1")
            .with_title("Edit a")
            .with_kind("other")
            .with_raw_input(json!({"p": 1}));
        let spread = call.with_kind("edit").with_locations(["/w/a"]);
        let keys: Vec<&String> = spread.0.keys().collect();
        assert_eq!(keys, ["toolCallId", "title", "kind", "rawInput", "locations"]);
        assert_eq!(spread.kind(), Some("edit"));
        assert_eq!(spread.location_paths(), ["/w/a"]);
    }

    #[test]
    fn an_explicit_null_input_is_not_an_absent_one() {
        let call = ToolCallUpdate::new("c1").with_raw_input(Value::Null);
        assert_eq!(call.raw_input(), Some(&Value::Null));
        assert_eq!(call.raw_output(), None);
    }

    #[test]
    fn a_new_files_diff_says_null() {
        let diff = ToolCallContent::diff("/w/a", None, "x");
        assert_eq!(diff.0.get("oldText"), Some(&Value::Null));
        assert_eq!(
            diff.0.keys().collect::<Vec<_>>(),
            ["type", "path", "oldText", "newText"]
        );
    }
}
