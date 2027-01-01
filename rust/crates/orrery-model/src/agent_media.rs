//! What a picture or recording an agent returned (#2536) may be shown as. The types are generated.
//!
//! From packages/core/src/model/agent-media.ts.

use orrery_js::string;

/// Bytes that are not what they were declared to be, or that are of no type checked here.
const OPAQUE: &str = "application/octet-stream";

/// Other names agents use for the types checked here.
fn same_type(named: &str) -> &str {
    match named {
        "image/jpg" => "image/jpeg",
        "audio/mp3" => "audio/mpeg",
        "audio/wave" | "audio/x-wav" | "audio/vnd.wave" => "audio/wav",
        other => other,
    }
}

/// The type the first bytes show: PNG, JPEG, GIF, WebP, MP3, WAV or Ogg; `None` for any other.
fn shown_type(bytes: &[u8]) -> Option<&'static str> {
    let at = |offset: usize, text: &[u8]| bytes.get(offset..).is_some_and(|rest| rest.starts_with(text));
    Some(if at(0, b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if at(0, b"\xff\xd8\xff") {
        "image/jpeg"
    } else if at(0, b"GIF87a") || at(0, b"GIF89a") {
        "image/gif"
    } else if at(0, b"RIFF") && at(8, b"WEBP") {
        "image/webp"
    } else if at(0, b"RIFF") && at(8, b"WAVE") {
        "audio/wav"
    } else if at(0, b"OggS") {
        "audio/ogg"
    // An ID3 tag, or an MPEG frame header of layer III.
    } else if at(0, b"ID3") || matches!(bytes, [0xff, second, ..] if second & 0xe6 == 0xe2) {
        "audio/mpeg"
    } else {
        return None;
    })
}

/// The media type `bytes` may be shown as: the declared one when it is a type checked here and the
/// first bytes agree, else `application/octet-stream`. A producer that names no exact type
/// (nothing, or a range such as `image/*`) gets the type the bytes show, if it is in that range.
pub fn checked_media_type(declared: Option<&str>, bytes: &[u8]) -> &'static str {
    let Some(shown) = shown_type(bytes) else {
        return OPAQUE;
    };
    let named = declared.unwrap_or_default().split(';').next().unwrap_or_default();
    let named = string::trim(named).to_lowercase();
    let exact = same_type(&named);
    let within = |range: &str| shown.strip_prefix(range).is_some_and(|rest| rest.starts_with('/'));
    if exact.is_empty() || exact == shown || exact.strip_suffix("/*").is_some_and(within) {
        shown
    } else {
        OPAQUE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AGENT_UPDATE_SUMMARY_SCHEMA, AgentUpdateSummary};
    use orrery_schema::Parse as _;
    use serde_json::json;

    const SAMPLES: [(&str, &[u8]); 7] = [
        ("image/png", b"\x89PNG\r\n\x1a\n\0\0\0\x0d"),
        ("image/jpeg", b"\xff\xd8\xff\xe0"),
        ("image/gif", b"GIF89a\x01\0\x01\0"),
        ("image/webp", b"RIFF\x04\0\0\0WEBP"),
        ("audio/wav", b"RIFF\x04\0\0\0WAVE"),
        ("audio/ogg", b"OggS\0\x02"),
        ("audio/mpeg", b"ID3\x04\0"),
    ];

    fn sample(of: &str) -> &'static [u8] {
        SAMPLES.iter().find(|(name, _)| *name == of).unwrap().1
    }

    #[test]
    fn keeps_a_type_when_the_first_bytes_agree() {
        for (name, bytes) in SAMPLES {
            assert_eq!(checked_media_type(Some(name), bytes), name);
            assert_eq!(checked_media_type(Some(&name.to_uppercase()), bytes), name);
        }
    }

    #[test]
    fn knows_an_mp3_without_a_tag_by_its_frame_header_and_not_another_mpeg_layer() {
        assert_eq!(checked_media_type(Some("audio/mpeg"), b"\xff\xfb\x90\0"), "audio/mpeg");
        assert_eq!(checked_media_type(Some("audio/mpeg"), b"\xff\xfd\x90\0"), OPAQUE);
    }

    #[test]
    fn knows_the_other_names_of_the_same_type() {
        assert_eq!(
            checked_media_type(Some("image/jpg"), sample("image/jpeg")),
            "image/jpeg"
        );
        assert_eq!(
            checked_media_type(Some("audio/mp3"), sample("audio/mpeg")),
            "audio/mpeg"
        );
        assert_eq!(
            checked_media_type(Some("audio/x-wav; rate=8000"), sample("audio/wav")),
            "audio/wav"
        );
    }

    #[test]
    fn makes_bytes_that_show_something_else_than_declared_opaque() {
        for (name, bytes) in [
            ("image/png", sample("image/jpeg")),
            ("image/svg+xml", b"<svg onload=alert(1)>"),
            ("text/html", sample("image/png")),
            ("image/png", b"<html>"),
            ("image/png", b""),
            ("image/tiff", b"II*\0"),
            ("image/*", sample("audio/wav")),
        ] {
            assert_eq!(checked_media_type(Some(name), bytes), OPAQUE, "{name}");
        }
    }

    #[test]
    fn takes_the_type_the_bytes_show_when_only_a_range_or_nothing_was_declared() {
        assert_eq!(checked_media_type(Some("image/*"), sample("image/webp")), "image/webp");
        assert_eq!(checked_media_type(None, sample("image/png")), "image/png");
    }

    #[test]
    fn a_log_from_before_media_and_one_with_a_later_reason_load() {
        let old = json!({ "kind": "tool_call_update", "toolCallId": "t", "result": { "text": "x", "length": 1 } });
        let mut later = old.clone();
        later["mediaOmitted"] = json!([{ "reason": "somethingNew", "detail": "Left out." }]);
        for update in [old, later] {
            assert_eq!(AGENT_UPDATE_SUMMARY_SCHEMA.safe_parse(&update).unwrap(), update);
            assert_eq!(json!(AgentUpdateSummary::parse(&update).unwrap()), update);
        }
    }
}
