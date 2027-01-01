//! Takes the pictures and recordings out of an agent's update (#2536), so that what is logged says
//! one was there and never holds its encoded bytes. One place for every route: each session turns
//! what its agent sent into an ACP update, and this reads that update.
//!
//! What counts is a block that says it holds encoded bytes, in the shapes agents send:
//! - ACP and MCP: `{ type: "image" | "audio", data, mimeType }`, and an embedded resource's `blob`;
//! - Claude's messages: `{ type: "base64", media_type, data }`;
//! - Codex: a `data:image/…;base64,…` or `data:audio/…` URL as a whole value.
//!
//! Each is replaced by a short note whatever its type, and handed on when it is a picture or audio.
//! Encoded bytes inside other text (a command that printed them) are text and stay as they are.
//! Nothing is fetched or read: a link to a picture, or a path, stays what the agent wrote.
//!
//! From packages/agents/src/update-media.ts.

use std::borrow::Cow;
use std::fmt;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_js::{json, regexp, string, uri};
use orrery_model::AgentMediaOmitted;
use serde_json::{Map, Value};

use crate::acp::{ContentBlock, SessionUpdate, ToolCallUpdate};

/// One picture or recording as the agent sent it: nothing about it has been checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentMediaItem {
    /// Said to be base64.
    pub data: String,
    /// The type the agent declared; `image/*` where its route sends none.
    pub media_type: String,
    /// The last part of the name the agent gave it, without folders.
    pub name: Option<String>,
}

/// One picture or recording that is somewhere else, for a session whose agent ran on another daemon (#2543).
#[derive(Clone)]
pub struct RemoteMediaItem {
    pub media_type: String,
    pub name: Option<String>,
    pub bytes: Rc<dyn MediaFetch>,
}

#[async_trait(?Send)]
pub trait MediaFetch {
    /// Called when the item's turn comes to be kept, so that one is held at a time; it answers the bytes
    /// or why there are none, within a bound of its own.
    async fn fetch(&self) -> Result<Vec<u8>, AgentMediaOmitted>;
}

impl fmt::Debug for RemoteMediaItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteMediaItem")
            .field("media_type", &self.media_type)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// A picture or recording that an update holds or names.
#[derive(Clone, Debug)]
pub enum UpdateMedia {
    Sent(AgentMediaItem),
    Remote(RemoteMediaItem),
}

impl UpdateMedia {
    pub fn media_type(&self) -> &str {
        match self {
            UpdateMedia::Sent(item) => &item.media_type,
            UpdateMedia::Remote(item) => &item.media_type,
        }
    }

    pub fn name(&self) -> Option<&str> {
        match self {
            UpdateMedia::Sent(item) => item.name.as_deref(),
            UpdateMedia::Remote(item) => item.name.as_deref(),
        }
    }
}

impl PartialEq for UpdateMedia {
    /// One that is elsewhere is equal to itself alone.
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (UpdateMedia::Sent(one), UpdateMedia::Sent(other)) => one == other,
            (UpdateMedia::Remote(one), UpdateMedia::Remote(other)) => Rc::ptr_eq(&one.bytes, &other.bytes),
            _ => false,
        }
    }
}

impl PartialEq<AgentMediaItem> for UpdateMedia {
    fn eq(&self, other: &AgentMediaItem) -> bool {
        matches!(self, UpdateMedia::Sent(item) if item == other)
    }
}

impl From<AgentMediaItem> for UpdateMedia {
    fn from(item: AgentMediaItem) -> Self {
        UpdateMedia::Sent(item)
    }
}

/// The items found, in order and each once: an agent often sends one both as a tool's raw output and as content.
type Taken = Vec<AgentMediaItem>;

fn take(items: &mut Taken, item: AgentMediaItem) {
    match items.iter_mut().find(|known| known.data == item.data) {
        None => items.push(item),
        Some(known) if known.name.is_none() && item.name.is_some() => *known = item,
        Some(_) => {}
    }
}

const NAME_MAX_CHARS: isize = 200;

/// The file name at the end of a URI or path; `None` when it has none.
pub fn media_file_name(uri: Option<&str>) -> Option<String> {
    let uri = uri.filter(|uri| !uri.starts_with("data:"))?;
    let start = string::slice(uri, 0, Some(4096));
    let path = start.split(['?', '#']).next().unwrap_or_default();
    let path = regexp!(r"^[a-z][a-z0-9+.-]*:\/\/[^/]*", "i").replace(path, "");
    let last = |path: &str| path.rsplit(['\\', '/']).next().unwrap_or_default().to_owned();
    let encoded = last(&path);
    // One that is not percent-encoded is a plain path.
    let name = uri::decode_component(&encoded).map_or(encoded, |decoded| last(&decoded));
    let name = regexp!(r"\p{C}", "gu").replace(&name, "");
    let name = string::slice(string::trim(&name), 0, Some(NAME_MAX_CHARS));
    (!matches!(&*name, "" | "." | "..")).then_some(name)
}

fn starts_with_any_case(text: &str, start: &str) -> bool {
    text.get(..start.len())
        .is_some_and(|own| own.eq_ignore_ascii_case(start))
}

/// The note left in place of the bytes.
fn note(media_type: &str) -> &'static str {
    if starts_with_any_case(media_type, "image/") {
        "[image]"
    } else if starts_with_any_case(media_type, "audio/") {
        "[audio]"
    } else {
        "[file]"
    }
}

fn replaced(item: AgentMediaItem, taken: Option<&mut Taken>) -> Value {
    let said = note(&item.media_type);
    if let Some(taken) = taken.filter(|_| said != "[file]") {
        take(taken, item);
    }
    said.into()
}

/// `data:image/png;base64,…` as a whole value; `None` for any other string.
fn data_url(value: &str) -> Option<AgentMediaItem> {
    if !starts_with_any_case(value, "data:") {
        return None;
    }
    let head = regexp!(r"^data:((?:image|audio)\/[a-z0-9.+-]+)(?:;[a-z0-9=.+-]+)*;base64,", "i")
        .exec(&string::slice(value, 0, Some(256)))?;
    Some(AgentMediaItem {
        data: value[head.bytes.end..].to_owned(),
        media_type: head.get(1)?.to_owned(),
        name: None,
    })
}

/// The field of `block` that holds encoded bytes, and what the block says of them.
fn encoded(block: &Map<String, Value>) -> Option<(&'static str, AgentMediaItem)> {
    let text = |field: &str| block.get(field).and_then(Value::as_str);
    let item = |data: &str, media_type: String, name: Option<String>| AgentMediaItem {
        data: data.to_owned(),
        media_type,
        name,
    };
    let name = || media_file_name(text("uri"));
    if let (Some(kind @ ("image" | "audio")), Some(data), Some(mime_type)) =
        (text("type"), text("data"), text("mimeType"))
    {
        // The block's own kind decides what it is; a type that contradicts it is only what was declared.
        let agrees = note(mime_type).trim_matches(['[', ']']) == kind;
        let media_type = if agrees {
            mime_type.to_owned()
        } else {
            format!("{kind}/*")
        };
        return Some(("data", item(data, media_type, name())));
    }
    if let (Some("base64"), Some(data), Some(media_type)) = (text("type"), text("data"), text("media_type")) {
        return Some(("data", item(data, media_type.to_owned(), None)));
    }
    let (blob, _) = text("blob").zip(text("uri"))?;
    let media_type = text("mimeType").unwrap_or_default().to_owned();
    Some(("blob", item(blob, media_type, name())))
}

/// `value` with each encoded block's bytes replaced by a note; `None` when there are none. (No value is
/// nested too deeply to walk: `orrery_js::json` reads none that is.)
fn without_media(value: &Value, mut taken: Option<&mut Taken>) -> Option<Value> {
    match value {
        Value::String(text) => data_url(text).map(|item| replaced(item, taken)),
        Value::Array(items) => {
            let mut changed: Option<Vec<Value>> = None;
            for (at, item) in items.iter().enumerate() {
                if let Some(next) = without_media(item, taken.as_deref_mut()) {
                    changed.get_or_insert_with(|| items.clone())[at] = next;
                }
            }
            changed.map(Value::Array)
        }
        Value::Object(block) => {
            let mut found = encoded(block);
            let mut changed = Vec::new();
            for (key, field) in block {
                let next = match found.take_if(|(name, _)| name == key) {
                    Some((_, item)) => Some(replaced(item, taken.as_deref_mut())),
                    None => without_media(field, taken.as_deref_mut()),
                };
                changed.push(next);
            }
            if changed.iter().all(Option::is_none) {
                return None;
            }
            let fields = block.iter().zip(changed);
            let fields = fields.map(|((key, field), next)| (key.clone(), next.unwrap_or_else(|| field.clone())));
            Some(Value::Object(fields.collect()))
        }
        _ => None,
    }
}

/// `update` as it may be summarized for the log, and the pictures and recordings that were in it, in
/// order, each once. Only what the agent returned is handed on (its messages, thoughts and tool results).
/// What a tool was called with, or a person's message played back, has its bytes replaced all the same.
pub fn take_update_media(update: &SessionUpdate) -> (Cow<'_, SessionUpdate>, Vec<AgentMediaItem>) {
    let mut taken = Taken::new();
    let stripped = match update {
        SessionUpdate::AgentMessageChunk(chunk) | SessionUpdate::AgentThoughtChunk(chunk) => {
            // A text chunk is text whatever it says; any other is logged by its kind alone.
            if !matches!(chunk.content, ContentBlock::Text(_)) {
                without_media(&json::to_value(&chunk.content), Some(&mut taken));
            }
            None
        }
        SessionUpdate::ToolCall(call) => without_media_in(call, &mut taken).map(SessionUpdate::ToolCall),
        SessionUpdate::ToolCallUpdate(call) => without_media_in(call, &mut taken).map(SessionUpdate::ToolCallUpdate),
        _ => None,
    };
    (stripped.map_or(Cow::Borrowed(update), Cow::Owned), taken)
}

fn without_media_in(call: &ToolCallUpdate, taken: &mut Taken) -> Option<ToolCallUpdate> {
    let stripped = |field: &str, taken: Option<&mut Taken>| without_media(call.0.get(field)?, taken);
    let mut changed = [
        ("rawInput", stripped("rawInput", None)),
        ("rawOutput", stripped("rawOutput", Some(taken))),
        ("content", stripped("content", Some(taken))),
    ];
    if changed.iter().all(|(_, next)| next.is_none()) {
        return None;
    }
    let fields = call.0.iter().map(|(key, field)| {
        let next = changed.iter_mut().find(|(name, _)| name == key);
        let next = next.and_then(|(_, next)| next.take());
        (key.clone(), next.unwrap_or_else(|| field.clone()))
    });
    Some(ToolCallUpdate(fields.collect()))
}

/// From packages/agents/test/update-media-2536.test.ts. What Claude and Codex send is tested where it is read.
#[cfg(test)]
mod tests {
    use orrery_js::buffer::to_base64;
    use orrery_js::json::{from_value, parse, stringify, to_value};
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;
    use crate::agents::{SessionUpdateEvent, summarize_update};

    fn picture() -> String {
        to_base64(&b"\x89PNG\r\n\x1a\nfirst picture".repeat(4))
    }

    fn other() -> String {
        to_base64(&b"\x89PNG\r\n\x1a\nanother picture".repeat(4))
    }

    fn sound() -> String {
        to_base64(&b"ID3 a recording".repeat(4))
    }

    fn image(data: String) -> Value {
        json!({ "type": "image", "data": data, "mimeType": "image/png" })
    }

    fn block(content: &Value) -> Value {
        json!({ "type": "content", "content": content })
    }

    fn done(over: Value) -> Value {
        let mut update = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed" });
        update
            .as_object_mut()
            .unwrap()
            .extend(over.as_object().unwrap().clone());
        update
    }

    fn item(data: String, media_type: &str) -> AgentMediaItem {
        AgentMediaItem {
            data,
            media_type: media_type.to_owned(),
            name: None,
        }
    }

    /// The event for `update`, with a check that its loggable part holds nothing encoded.
    fn event_of(update: Value) -> SessionUpdateEvent {
        let event = SessionUpdateEvent::new("s", from_value(update).unwrap(), 1);
        let logged = stringify(&to_value(&event.summary));
        for data in [picture(), other(), sound()] {
            assert!(!logged.contains(&data[..24]), "{logged}");
        }
        assert_eq!(summarize_update(&event.raw), event.summary);
        event
    }

    fn result_of(event: &SessionUpdateEvent) -> &str {
        &event.summary.result.as_ref().unwrap().text
    }

    #[test]
    fn keeps_the_text_of_a_mixed_result_and_leaves_a_note_for_each_picture() {
        let update = done(json!({ "content": [
            block(&json!({ "type": "text", "text": "before" })),
            block(&image(picture())),
            block(&json!({ "type": "text", "text": "after" })),
            block(&json!({ "type": "audio", "data": sound(), "mimeType": "audio/mpeg" })),
        ] }));
        let event = event_of(update.clone());
        assert_eq!(
            *event.media,
            [item(picture(), "image/png"), item(sound(), "audio/mpeg")]
        );
        for part in ["before", "after", "[image]", "[audio]"] {
            assert!(result_of(&event).contains(part), "{part}");
        }
        // The update itself is the session's: it is handed on as it came.
        assert_eq!(to_value(&event.raw), update);
    }

    #[test]
    fn hands_on_once_what_came_both_as_raw_output_and_as_content_in_any_shape_agents_use() {
        let source = json!({ "type": "base64", "media_type": "image/png", "data": picture() });
        let event = event_of(done(json!({
            "rawOutput": [{ "type": "image", "source": source }],
            "content": [block(&image(picture())), block(&image(other()))],
        })));
        assert_eq!(*event.media, [item(picture(), "image/png"), item(other(), "image/png")]);
        assert!(result_of(&event).contains("[image]"));
    }

    #[test]
    fn names_a_picture_sent_as_an_embedded_resource_without_its_folders() {
        let uri = "file:///home/someone/shots/my%20plot.png";
        let resource = json!({ "uri": uri, "mimeType": "image/png", "blob": picture() });
        let event = event_of(done(
            json!({ "content": [block(&json!({ "type": "resource", "resource": resource }))] }),
        ));
        let named = AgentMediaItem {
            name: Some("my plot.png".to_owned()),
            ..item(picture(), "image/png")
        };
        assert_eq!(*event.media, [named]);
    }

    #[test]
    fn replaces_another_embedded_files_bytes_too_and_does_not_hand_them_on() {
        let resource = json!({ "uri": "file:///a/report.pdf", "mimeType": "application/pdf", "blob": picture() });
        let event = event_of(done(
            json!({ "content": [block(&json!({ "type": "resource", "resource": resource }))] }),
        ));
        assert!(event.media.is_empty());
        assert!(result_of(&event).contains("[file]"));
    }

    #[test]
    fn replaces_what_a_tool_was_called_with_and_does_not_hand_it_on() {
        let event = event_of(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "t1",
            "title": "Edit picture",
            "rawInput": { "source": format!("data:image/png;base64,{}", picture()), "prompt": "brighter" },
        }));
        assert!(event.media.is_empty());
        let args = event.summary.args.unwrap().text;
        assert_eq!(args, r#"{"source":"[image]","prompt":"brighter"}"#);
    }

    #[test]
    fn takes_the_picture_in_a_message_which_the_log_already_named_by_its_kind() {
        let event = event_of(json!({ "sessionUpdate": "agent_message_chunk", "content": image(picture()) }));
        assert_eq!(
            to_value(&event.summary),
            json!({ "kind": "agent_message_chunk", "text": "[image]" })
        );
        assert_eq!(*event.media, [item(picture(), "image/png")]);
        // A person's own message played back is not something the agent returned.
        let event = event_of(json!({ "sessionUpdate": "user_message_chunk", "content": image(picture()) }));
        assert!(event.media.is_empty());
    }

    #[test]
    fn leaves_a_link_to_a_picture_and_text_that_only_mentions_one_as_they_are() {
        let raw = json!({
            "url": "https://example.test/a.png", "type": "image", "note": "see data:image/png;base64, below",
        });
        let event = event_of(done(json!({ "rawOutput": raw })));
        assert!(event.media.is_empty());
        assert_eq!(result_of(&event), stringify(&raw));
    }

    #[test]
    fn does_not_rebuild_an_update_that_holds_none() {
        let update = done(json!({ "rawOutput": { "lines": ["a", { "b": 1 }], "none": null } }));
        let update: SessionUpdate = from_value(update).unwrap();
        assert!(matches!(take_update_media(&update).0, Cow::Borrowed(_)));
    }

    /// TypeScript walks a body as deep as it comes and drops one too deep to walk. Here it is refused where it is
    /// read, so none that deep arrives.
    #[test]
    fn walks_a_body_as_deep_as_one_can_be_read() {
        let nested = |depth: usize| format!("{}{}{}", "[".repeat(depth), image(picture()), "]".repeat(depth));
        assert!(parse(&nested(200_000)).is_err());
        let deepest = (1..).map(|n| 200_000 >> n).find(|depth| parse(&nested(*depth)).is_ok());
        let event = event_of(done(json!({ "rawOutput": parse(&nested(deepest.unwrap())).unwrap() })));
        assert_eq!(*event.media, [item(picture(), "image/png")]);
    }

    #[test]
    fn tells_a_files_name_from_its_address() {
        let named = |uri: &str| media_file_name(Some(uri));
        for (uri, name) in [
            ("file:///a/b.png?size=2#top", Some("b.png")),
            (r"C:\shots\b.png", Some("b.png")),
            ("https://example.test", None),
            ("https://example.test/a%2Fb.png", Some("b.png")),
            ("a/100%.png", Some("100%.png")),
            ("a/\u{202e}gnp.exe\u{7}", Some("gnp.exe")),
            ("a/..", None),
            ("a/", None),
            ("data:image/png;base64,AAAA", None),
            ("", None),
        ] {
            assert_eq!(named(uri).as_deref(), name, "{uri}");
        }
        assert_eq!(named(&"x".repeat(300)).unwrap().len(), 200);
        assert_eq!(media_file_name(None), None);
    }

    #[test]
    fn knows_a_data_address_only_as_a_whole_value_of_a_picture_or_recording() {
        let found = |text: &str| data_url(text).map(|item| (item.media_type, item.data));
        let some = |media_type: &str, data: &str| Some((media_type.to_owned(), data.to_owned()));
        assert_eq!(found("DATA:Image/PNG;Base64,AAAA"), some("Image/PNG", "AAAA"));
        assert_eq!(found("data:audio/ogg;codecs=opus;base64,"), some("audio/ogg", ""));
        for none in [
            "data:image/png,AAAA",
            "data:text/plain;base64,AAAA",
            " data:image/png;base64,AAAA",
            "data:",
            "dat\u{e9}:image/png",
        ] {
            assert_eq!(found(none), None, "{none}");
        }
    }
}
