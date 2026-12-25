//! From packages/protocol/src/artifacts.ts.

/// Media types that are text without saying `text/`.
const TEXT_MEDIA_TYPES: &[&str] = &[
    "application/json",
    "application/xml",
    "application/yaml",
    "application/x-yaml",
    "application/toml",
    "application/javascript",
    "application/typescript",
    "application/x-ndjson",
    "application/sql",
    "application/x-sh",
    "application/x-patch",
];

/// Whether a body of this media type is text a client can render. Generous with the
/// structured suffixes (`+json`, `+xml`, `+yaml`): a media type nobody registered is still
/// text when it says so.
pub fn is_text_media_type(media_type: &str) -> bool {
    let named = media_type.split(';').next().unwrap_or("");
    let named = orrery_js::string::trim(named).to_lowercase();
    named.starts_with("text/")
        || ["+json", "+xml", "+yaml"].iter().any(|suffix| named.ends_with(suffix))
        || TEXT_MEDIA_TYPES.contains(&&*named)
}
