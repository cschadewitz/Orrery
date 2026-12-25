//! Artifact permission projections at the outbound boundary only. Always copy changed paths:
//! stored events and frames shared with artifact readers must keep their original references.
//! This covers schema-defined artifact links, not arbitrary strings in user-authored data.
//!
//! Everything here works on the JSON that is about to leave, so what a projection does not name goes
//! out as it was.

use std::borrow::Cow;

use orrery_base::{Json, JsonObject, json};

/// Events whose whole purpose is artifact data, metadata or references are withheld.
pub fn artifact_event(kind: &str) -> bool {
    kind.starts_with("artifact.") || kind == "step.inputs" || kind == "plan.signals.rejected"
}

fn set(value: &mut Json, key: &str, to: Json) {
    if let Json::Object(fields) = value {
        fields.insert(key.to_owned(), to);
    }
}

fn each(value: Option<&mut Json>, mut change: impl FnMut(&mut Json)) {
    if let Some(Json::Array(items)) = value {
        items.iter_mut().for_each(&mut change);
    }
}

/// A `runs.get` result without its artifacts.
pub fn run_without_artifacts(mut result: Json) -> Json {
    set(&mut result, "artifacts", json!([]));
    each(result.get_mut("steps"), |step| {
        set(step, "inputArtifactIds", json!([]));
        set(step, "outputArtifactIds", json!([]));
    });
    result
}

/// Keep lifecycle events and their cursors, but clear their schema-defined artifact links.
pub fn event_without_artifacts(event: &Json) -> Cow<'_, Json> {
    let clear = |change: &dyn Fn(&mut Json)| {
        let mut event = event.clone();
        if let Some(payload) = event.get_mut("payload") {
            change(payload);
        }
        Cow::Owned(event)
    };
    let without_ids = |holder: &mut Json| {
        if let Some(result) = holder.get_mut("result") {
            set(result, "artifactIds", json!([]));
        }
    };
    match event.get("type").and_then(Json::as_str) {
        Some("step.started") => clear(&|payload| set(payload, "inputArtifactIds", json!([]))),
        Some("step.completed") => clear(&without_ids),
        // A checkpoint attempt's seed (#357) carries the reused artifacts and their references.
        Some("run.created")
            if event
                .get("payload")
                .is_some_and(|payload| payload.get("checkpoint").is_some()) =>
        {
            clear(&|payload| {
                if let Some(checkpoint) = payload.get_mut("checkpoint") {
                    set(checkpoint, "artifacts", json!([]));
                    each(checkpoint.get_mut("steps"), without_ids);
                }
            })
        }
        _ => Cow::Borrowed(event),
    }
}

/// Optional provenance links may be omitted while retaining the origin's kind/run/actor.
fn origin_without_artifact(holder: &mut JsonObject) {
    if let Some(Json::Object(origin)) = holder.get_mut("origin") {
        origin.shift_remove("artifactId");
    }
}

/// The model's update summaries end in the serialized changes; retain their readable prefix.
fn projected_update_summary(summary: &str, payload: &JsonObject, original: &Json, changes: &Json) -> String {
    match summary.strip_suffix(&orrery_js::json::stringify(original)) {
        Some(prefix) => format!("{prefix}{}", orrery_js::json::stringify(changes)),
        None => orrery_js::json::stringify(payload),
    }
}

fn journal_entry_without_artifacts(mut entry: Json) -> Json {
    let Json::Object(fields) = &mut entry else { return entry };
    let kind = fields.get("type").and_then(Json::as_str).unwrap_or_default().to_owned();
    let summary = fields
        .get("summary")
        .and_then(Json::as_str)
        .unwrap_or_default()
        .to_owned();
    let mut projected = None;
    if let Some(Json::Object(payload)) = fields.get_mut("payload") {
        match kind.as_str() {
            "work-item.added" => {
                if let Some(item) = payload.get_mut("workItem") {
                    set(item, "produced", json!({}));
                }
            }
            "work-item.updated" => {
                let original = payload.get("changes").cloned().unwrap_or_default();
                if original.get("produced").is_some() {
                    let mut visible = original.clone();
                    set(&mut visible, "produced", json!({}));
                    payload.insert("changes".to_owned(), visible.clone());
                    projected = Some(projected_update_summary(&summary, payload, &original, &visible));
                }
            }
            "dependency.added" | "risk.raised" | "decision.opened" => {
                let field = match kind.as_str() {
                    "dependency.added" => "dependency",
                    "risk.raised" => "risk",
                    _ => "decision",
                };
                if let Some(Json::Object(entity)) = payload.get_mut(field) {
                    origin_without_artifact(entity);
                }
            }
            "risk.updated" | "decision.updated" => {
                let original = payload.get("changes").cloned().unwrap_or_default();
                // An entity with no origin is left as it is, summary included.
                if original
                    .get("origin")
                    .is_some_and(|origin| origin.is_object() || origin.is_array())
                {
                    let mut visible = original.clone();
                    if let Json::Object(changes) = &mut visible {
                        origin_without_artifact(changes);
                    }
                    payload.insert("changes".to_owned(), visible.clone());
                    projected = Some(if kind == "risk.updated" {
                        projected_update_summary(&summary, payload, &original, &visible)
                    } else {
                        orrery_js::json::stringify(payload)
                    });
                }
            }
            _ => {}
        }
    }
    origin_without_artifact(fields);
    if let Some(summary) = projected {
        fields.insert("summary".to_owned(), summary.into());
    }
    entry
}

/// The journal is the only plan response carrying artifact provenance/produced maps.
pub fn journal_without_artifacts(mut page: Json) -> Json {
    if let Some(entries) = page.get_mut("entries")
        && let Json::Array(all) = entries.take()
    {
        let kept = all
            .into_iter()
            .filter(|entry| entry.get("type").and_then(Json::as_str) != Some("signals.rejected"));
        *entries = kept.map(journal_entry_without_artifacts).collect();
    }
    page
}

/// The media types whose bodies a phone may be sent (#472): prose a person reads, shown as inert
/// text. Structured text (JSON, YAML, a diff, source code) is machine output or configuration as
/// often as it is a report, so it is not here, and neither is anything that is not text.
pub const MOBILE_ARTIFACT_TEXT_TYPES: &[&str] = &["text/plain", "text/markdown", "text/x-markdown"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MobileWithheld {
    Redacted,
    Binary,
    TooLarge,
}

impl MobileWithheld {
    pub fn as_str(self) -> &'static str {
        match self {
            MobileWithheld::Redacted => "redacted",
            MobileWithheld::Binary => "binary",
            MobileWithheld::TooLarge => "tooLarge",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MobileArtifactBody {
    Available { text: String, truncated: bool },
    Withheld(MobileWithheld),
}

/// What an artifact read says of the body, for `mobile_artifact_body`.
#[derive(Clone, Copy, Debug, Default)]
pub struct ArtifactRead<'a> {
    pub media_type: &'a str,
    pub text: Option<&'a str>,
    /// The reader replaced a protected value.
    pub redacted: bool,
    /// Why the reader declined the body.
    pub omitted: Option<MobileWithheld>,
}

/// What of an artifact read may leave for a phone. A body is sent only for an allowlisted text
/// type, only when the shared reader returned it whole and unredacted, and cut to `max_bytes` of
/// UTF-8 at a character boundary, saying so. Everything else is a state and no text:
///
/// - a media type outside the allowlist is `binary`, or `redacted` when it is some other text
///   (`is_text_media_type`);
/// - a body the reader declined is `binary` or `tooLarge`, as the reader said;
/// - a body in which the reader replaced a protected value is `redacted`: the phone is told
///   something was withheld, and is not sent the rest with holes in it.
pub fn mobile_artifact_body(
    read: ArtifactRead<'_>,
    max_bytes: usize,
    is_text_media_type: impl Fn(&str) -> bool,
) -> MobileArtifactBody {
    use MobileArtifactBody::Withheld;
    let kind = orrery_js::string::trim(read.media_type.split(';').next().unwrap_or_default()).to_lowercase();
    if !MOBILE_ARTIFACT_TEXT_TYPES.contains(&kind.as_str()) {
        return Withheld(if is_text_media_type(&kind) {
            MobileWithheld::Redacted
        } else {
            MobileWithheld::Binary
        });
    }
    if let Some(omitted) = read.omitted {
        return Withheld(omitted);
    }
    let Some(text) = read.text.filter(|_| !read.redacted) else {
        return Withheld(MobileWithheld::Redacted);
    };
    let whole = orrery_js::string::to_utf8(text);
    if whole.len() <= max_bytes {
        return MobileArtifactBody::Available {
            text: text.to_owned(),
            truncated: false,
        };
    }
    // Back off to the start of the character the cut would split.
    let mut end = max_bytes;
    while !whole.is_char_boundary(end) {
        end -= 1;
    }
    MobileArtifactBody::Available {
        text: whole.get(..end).unwrap_or_default().to_owned(),
        truncated: true,
    }
}
