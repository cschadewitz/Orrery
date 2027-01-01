//! What to call a file (#2534): a file name without folders, made from an artifact's name or path.
//!
//! Both are an agent's words, so the result is a name and nothing else: the last part of a path, with
//! no control or text-direction characters (which can make `gpj.exe` read as `exe.jpg`) and none of
//! the characters Windows gives a meaning. It is still untrusted text: a client that writes it to a
//! disk applies that disk's own rules.

use orrery_js::string::{is_well_formed, trim, trim_start};

use super::media_type::media_type_essence;

/// The extensions a type's files have, the usual one first.
const EXTENSIONS: &[(&str, &[&str])] = &[
    ("image/png", &["png"]),
    ("image/jpeg", &["jpg", "jpeg", "jfif"]),
    ("image/gif", &["gif"]),
    ("image/webp", &["webp"]),
    ("image/avif", &["avif"]),
    ("image/svg+xml", &["svg"]),
    ("video/mp4", &["mp4", "m4v"]),
    ("audio/mp4", &["m4a", "mp4"]),
    ("video/webm", &["webm"]),
    ("audio/webm", &["weba", "webm"]),
    ("video/ogg", &["ogv", "ogg"]),
    ("audio/ogg", &["ogg", "oga", "opus"]),
    ("application/ogg", &["ogx", "ogg"]),
    ("audio/mpeg", &["mp3"]),
    ("audio/wav", &["wav"]),
    ("application/pdf", &["pdf"]),
    ("application/zip", &["zip"]),
    ("application/json", &["json"]),
    ("application/x-ndjson", &["ndjson", "jsonl"]),
    ("application/yaml", &["yaml", "yml"]),
    ("application/x-yaml", &["yaml", "yml"]),
    ("application/xml", &["xml"]),
    ("text/xml", &["xml"]),
    ("text/markdown", &["md", "markdown"]),
    ("text/html", &["html", "htm"]),
    ("text/csv", &["csv"]),
];

fn extensions_of(essence: &str) -> Option<&'static [&'static str]> {
    let mut known = EXTENSIONS.iter();
    known.find(|(of, _)| *of == essence).map(|(_, extensions)| *extensions)
}

/// The first type above whose files have this name's extension. What a name says, no more.
pub fn media_type_of_name(name: &str) -> Option<&'static str> {
    let extension = extension_of(name)?.to_ascii_lowercase();
    let mut known = EXTENSIONS.iter();
    known
        .find(|(_, extensions)| extensions.contains(&extension.as_str()))
        .map(|(media_type, _)| *media_type)
}

/// Room for a suffix a client adds, inside the 255 bytes most file systems allow.
const MAX_NAME_BYTES: usize = 200;

/// The extension without its dot, or nothing: a leading dot starts a name, not an extension.
/// `/.\.([A-Za-z0-9]{1,16})$/`, where the first dot is no end of a line.
fn extension_of(name: &str) -> Option<&str> {
    let (stem, extension) = name.rsplit_once('.')?;
    let known = (1..=16).contains(&extension.len()) && extension.bytes().all(|byte| byte.is_ascii_alphanumeric());
    let named = stem.ends_with(|char| !matches!(char, '\n' | '\r' | '\u{2028}' | '\u{2029}'));
    (known && named).then_some(extension)
}

/// `/[\p{Cc}\p{Cs}\p{Zl}\p{Zp}\p{Bidi_Control}]/u`: what would change how a name reads.
fn is_hidden(char: char) -> bool {
    matches!(
        char,
        '\u{2028}' | '\u{2029}' | '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    ) || char.is_control()
        || !is_well_formed(char.encode_utf8(&mut [0; 4]))
}

/// Remove what would change how the name reads, before a protected value is looked for in it.
pub(super) fn plain(text: &str) -> String {
    text.chars().filter(|char| !is_hidden(*char)).collect()
}

fn base_name(text: &str) -> String {
    let base = text.split(['/', '\\']).rfind(|part| !trim(part).is_empty());
    let base = base
        .unwrap_or_default()
        .replace(['<', '>', ':', '"', '|', '?', '*'], "_");
    let base = trim_start(base.trim_end_matches(['.', ' ']));
    if base.chars().all(|char| char == '.') {
        String::new()
    } else {
        base.to_owned()
    }
}

/// As much of `text` as fits in `bytes` bytes of UTF-8, cut between characters.
fn fit(text: &str, bytes: usize) -> &str {
    &text[..text.floor_char_boundary(bytes)]
}

/// What a name is made from.
pub struct Named<'a> {
    pub name: &'a str,
    pub path: Option<&'a str>,
    pub media_type: &'a str,
}

/// The name of a file sent as `media_type`. Its extension is one that type's files have; for a type
/// without a known one it is the name's own, else the path's. `redact` takes out the run's protected
/// values, and runs again on what the removal of characters may have joined up.
pub fn safe_file_name(file: Named<'_>, redact: impl Fn(&str) -> String) -> String {
    let clean = |text: &str| base_name(&redact(&plain(&redact(text))));
    let path = clean(file.path.unwrap_or_default());
    let mut name = clean(file.name);
    if name.is_empty() {
        name = if path.is_empty() {
            "file".to_owned()
        } else {
            path.clone()
        };
    }
    let own = extension_of(&name);
    let essence = media_type_essence(file.media_type);
    let wanted = match extensions_of(&essence) {
        Some(known) => own
            .filter(|own| known.contains(&own.to_ascii_lowercase().as_str()))
            .or(Some(known[0])),
        None => own
            .or_else(|| extension_of(&path))
            .or((essence == "text/plain").then_some("txt")),
    };
    let Some(wanted) = wanted else {
        return fit(&name, MAX_NAME_BYTES).to_owned();
    };
    let suffix = format!(".{wanted}");
    let stem = if own == Some(wanted) {
        &name[..name.len() - suffix.len()]
    } else {
        &name
    };
    fit(stem, MAX_NAME_BYTES - suffix.len()).to_owned() + &suffix
}
