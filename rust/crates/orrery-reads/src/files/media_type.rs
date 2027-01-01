//! The media type a file is sent with (#2534).
//!
//! A producer says what its file is, and a client shows a picture or plays a sound on that word. So
//! for the types a client displays, the claim is held to the first bytes, and one that does not match
//! is sent as `application/octet-stream`. The check reads a signature and no more: it says the file
//! starts like a PNG, not that it is a sound one, and MP3's is only a dozen bits.
//!
//! Any other type is the producer's claim, passed on. SVG is one of those: it is text.

use orrery_js::string::{is_space, trim};
use orrery_protocol::OPAQUE_MEDIA_TYPE;

/// How many of a file's first bytes the check reads.
pub const MEDIA_HEAD_BYTES: usize = 4096;

fn at(head: &[u8], offset: usize, text: &[u8]) -> bool {
    head.get(offset..).is_some_and(|rest| rest.starts_with(text))
}

/// The brands an ISO media file (`ftyp`, its first box) says it follows; none when it is not one.
fn iso_brands(head: &[u8]) -> Vec<&[u8]> {
    if head.len() < 16 || !at(head, 4, b"ftyp") {
        return Vec::new();
    }
    let size = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
    // The four bytes after the major brand are its version.
    let others = head[..size.min(head.len())].get(16..).unwrap_or_default();
    let mut brands = vec![&head[8..12]];
    brands.extend(others.as_chunks::<4>().0.iter().map(|brand| brand.as_slice()));
    brands
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn is_mp4(head: &[u8]) -> bool {
    iso_brands(head).iter().any(|brand| match brand {
        [b'i', b's', b'o', last] | [b'm', b'p', b'4', last] => is_word(*last),
        [b'M', b'4', kind, b' '] => b"ABPV".contains(kind),
        other => matches!(*other, b"avc1" | b"dash" | b"MSNV"),
    })
}

fn is_avif(head: &[u8]) -> bool {
    iso_brands(head).iter().any(|brand| matches!(*brand, b"avif" | b"avis"))
}

/// An EBML header whose DocType is `webm`; `matroska` is the same container and not a match.
fn is_webm(head: &[u8]) -> bool {
    if !at(head, 0, b"\x1a\x45\xdf\xa3") {
        return false;
    }
    let Some(doc_type) = head.windows(2).position(|pair| pair == b"\x42\x82") else {
        return false;
    };
    // Its size comes first, in one to eight bytes: as many as the leading zero bits of the first, and one more.
    let size_bytes = head.get(doc_type + 2).unwrap_or(&0).leading_zeros() as usize + 1;
    at(head, doc_type + 2 + size_bytes, b"webm")
}

fn is_ogg(head: &[u8]) -> bool {
    at(head, 0, b"OggS")
}

/// An ID3 tag, or the header of an MPEG layer III frame with a rate the format defines.
fn is_mp3(head: &[u8]) -> bool {
    if at(head, 0, b"ID3") {
        return true;
    }
    let [sync, version, rates, _, ..] = *head else {
        return false;
    };
    sync == 0xff
        && version & 0xe0 == 0xe0
        && version & 0x18 != 0x08
        && version & 0x06 == 0x02
        && rates & 0xf0 != 0xf0
        && rates & 0x0c != 0x0c
}

fn is_riff(head: &[u8], form: &[u8]) -> bool {
    at(head, 0, b"RIFF") && at(head, 8, form)
}

/// Whether `head` starts as files of the type `essence` do; `None` for a type a client does not display.
fn starts_as(essence: &str, head: &[u8]) -> Option<bool> {
    Some(match essence {
        "image/png" => at(head, 0, b"\x89PNG\r\n\x1a\n"),
        "image/jpeg" => at(head, 0, b"\xff\xd8\xff"),
        "image/gif" => at(head, 0, b"GIF87a") || at(head, 0, b"GIF89a"),
        "image/webp" => is_riff(head, b"WEBP"),
        "image/avif" => is_avif(head),
        "video/mp4" | "audio/mp4" => is_mp4(head),
        "video/webm" | "audio/webm" => is_webm(head),
        "video/ogg" | "audio/ogg" | "application/ogg" => is_ogg(head),
        "audio/mpeg" => is_mp3(head),
        "audio/wav" => is_riff(head, b"WAVE"),
        "application/pdf" => at(head, 0, b"%PDF-"),
        _ => return None,
    })
}

/// Other spellings producers use, as the name a client knows.
fn usual_name(essence: &str) -> &str {
    match essence {
        "image/jpg" => "image/jpeg",
        "audio/mp3" => "audio/mpeg",
        "audio/x-m4a" => "audio/mp4",
        "audio/wave" | "audio/x-wav" => "audio/wav",
        other => other,
    }
}

/// `type/subtype`, lower case and without parameters.
pub fn media_type_essence(media_type: &str) -> String {
    let essence = media_type.split(';').next().unwrap_or_default();
    trim(essence).to_lowercase()
}

/// `/^[\w!#$&^.+-]+\/[\w!#$&^.+-]+\s*(?:;[\x20-\x7e]*)?$/`
fn is_media_type(text: &str) -> bool {
    let is_part =
        |part: &str| !part.is_empty() && part.bytes().all(|byte| is_word(byte) || b"!#$&^.+-".contains(&byte));
    let (essence, parameters) = text.split_once(';').unwrap_or((text, ""));
    let named = essence.trim_end_matches(is_space).split_once('/');
    named.is_some_and(|(r#type, subtype)| is_part(r#type) && is_part(subtype))
        && parameters.bytes().all(|byte| matches!(byte, b' '..=b'~'))
}

/// The type to send for a file whose producer says `declared` and that starts with `head`.
pub fn served_media_type(declared: &str, head: &[u8]) -> String {
    let claimed = media_type_essence(declared);
    let essence = usual_name(&claimed);
    let served = match starts_as(essence, head) {
        Some(true) => essence,
        Some(false) => OPAQUE_MEDIA_TYPE,
        // A client may put this in a header: anything that is not a media type is not passed on.
        None if is_media_type(declared) => declared,
        None => OPAQUE_MEDIA_TYPE,
    };
    served.to_owned()
}
