//! The parts under `files.stat` and `files.read` (#2534): which first bytes a media type is held to,
//! what a file is called, what a protected value does to its bytes, and the bodies held between two
//! pieces. From packages/daemon/test/files-parts-2534.test.ts, and the answers its functions gave
//! (rust/vectors/reads/files.rec.mjs, whose cases have those of that file's "agrees with the whole").

use std::cell::Cell;
use std::sync::Arc;
use std::time::Duration;

use orrery_base::{Json, OrreryError, Result, json};
use orrery_js::buffer::from_base64;
use orrery_js::json::{parse, stringify};
use orrery_protocol::OPAQUE_MEDIA_TYPE;
use orrery_reads::files::media_type::{MEDIA_HEAD_BYTES, media_type_essence, served_media_type};
use orrery_reads::files::name::{Named, media_type_of_name, safe_file_name};
use orrery_reads::files::prepared_bodies::{Body, Prepared, PreparedBodies};
use orrery_reads::files::protected_bytes::{Redacted, holds_protected, redact_text_bytes};
use orrery_store::{protected_needles, redact_execution_value};
use orrery_testkit::{local, local_paused};
use orrery_vectors::{Answer, Case, load};
use pretty_assertions::assert_eq;

/// An input as JavaScript reads it: some of the text has half a surrogate pair.
fn input(case: &Case) -> Json {
    parse(&case.input).unwrap()
}

fn text(value: &Json) -> Answer {
    Answer::Output(stringify(value))
}

/// The first box of an ISO media file: its size, `ftyp`, the major brand, a version and the others.
fn ftyp(major: &str, compatible: &[&str]) -> Vec<u8> {
    let rest = format!("ftyp{major}\0\0\0\0{}", compatible.concat());
    let size = (rest.len() as u32 + 4).to_be_bytes();
    [&size, rest.as_bytes(), b"\0\0\0\x08mdat"].concat()
}

/// An EBML header, as Matroska and WebM start: `size` is the length of the DocType.
fn ebml(doc_type: &str, size: &[u8]) -> Vec<u8> {
    let head = b"\x1a\x45\xdf\xa3\x9f\x42\x86\x81\x01\x42\x82";
    [head, size, doc_type.as_bytes()].concat()
}

fn heads() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("png", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec()),
        ("jpeg", b"\xff\xd8\xff\xe0\0\x10JFIF".to_vec()),
        ("gif", b"GIF89a\x01\0\x01\0".to_vec()),
        ("webp", b"RIFF\x24\0\0\0WEBPVP8 ".to_vec()),
        ("avif", ftyp("mif1", &["miaf", "avif"])),
        ("mp4", ftyp("isom", &["avc1"])),
        ("m4a", ftyp("M4A ", &["mp42"])),
        ("webm", ebml("webm", b"\x84")),
        ("ogg", b"OggS\0\x02".to_vec()),
        ("mp3", b"\xff\xfb\x90\x64".to_vec()),
        ("id3", b"ID3\x04\0\0".to_vec()),
        ("wav", b"RIFF\x24\0\0\0WAVEfmt ".to_vec()),
        ("pdf", b"%PDF-1.7\n".to_vec()),
    ]
}

#[test]
fn passes_each_displayed_type_for_its_own_bytes_and_no_others() {
    let own: [(&str, &[&str]); 14] = [
        ("image/png", &["png"]),
        ("image/jpeg", &["jpeg"]),
        ("image/gif", &["gif"]),
        ("image/webp", &["webp"]),
        ("image/avif", &["avif"]),
        ("video/mp4", &["mp4", "m4a"]),
        ("audio/mp4", &["mp4", "m4a"]),
        ("video/webm", &["webm"]),
        ("audio/webm", &["webm"]),
        ("video/ogg", &["ogg"]),
        ("audio/ogg", &["ogg"]),
        ("audio/mpeg", &["mp3", "id3"]),
        ("audio/wav", &["wav"]),
        ("application/pdf", &["pdf"]),
    ];
    for (r#type, matching) in own {
        for (what, head) in heads() {
            let expected = if matching.contains(&what) {
                r#type
            } else {
                OPAQUE_MEDIA_TYPE
            };
            assert_eq!(served_media_type(r#type, &head), expected, "{type} for {what}");
        }
    }
}

#[test]
fn finds_a_webms_name_behind_a_size_of_any_length() {
    for size in [&b"\x84"[..], b"\x40\x04", b"\x01\0\0\0\0\0\0\x04"] {
        assert_eq!(served_media_type("video/webm", &ebml("webm", size)), "video/webm");
        assert_eq!(served_media_type("video/webm", &ebml("mkva", size)), OPAQUE_MEDIA_TYPE);
    }
    assert_eq!(served_media_type("video/webm", &ebml("webm", b"\0")), OPAQUE_MEDIA_TYPE);
}

#[test]
fn does_not_match_a_near_miss() {
    for (r#type, head) in [
        ("video/webm", ebml("matroska", b"\x88")),
        ("image/avif", ftyp("heic", &["mif1", "heic"])),
        ("video/mp4", ftyp("heic", &["mif1", "heic"])),
        ("audio/mpeg", b"\xff\xf1\x50\x80".to_vec()),
        ("audio/mpeg", b"\xff\xfb\xf0\x64".to_vec()),
        ("image/png", b"\x89PN".to_vec()),
        ("audio/mp4", b"\0\0\0".to_vec()),
        ("application/pdf", Vec::new()),
    ] {
        assert_eq!(served_media_type(r#type, &head), OPAQUE_MEDIA_TYPE, "{type}");
    }
}

#[test]
fn answers_a_displayed_type_by_its_usual_name_and_passes_any_other_on_as_it_was_claimed() {
    let head = |of: &str| heads().into_iter().find(|(what, _)| *what == of).unwrap().1;
    assert_eq!(served_media_type("image/JPG", &head("jpeg")), "image/jpeg");
    assert_eq!(served_media_type("Image/PNG; foo=bar", &head("png")), "image/png");
    assert_eq!(served_media_type("audio/x-wav", &head("wav")), "audio/wav");
    for claimed in [
        "text/plain; charset=utf-8",
        "text/plain \t; charset=utf-8",
        "image/svg+xml",
        "application/zip",
        "image/tiff",
    ] {
        assert_eq!(served_media_type(claimed, b"anything"), claimed);
    }
    for broken in [
        "",
        "png",
        "text/html\r\nx-other: 1",
        "text/html\r\n",
        "text/html\n; charset=utf-8",
        "text/html\u{2028}",
        "text/ html",
        "constructor",
    ] {
        assert_eq!(served_media_type(broken, b"anything"), OPAQUE_MEDIA_TYPE);
    }
}

#[test]
fn media_types_as_typescript_serves_them() {
    load("reads/files.media").check(|case| {
        let given = input(case);
        let head = from_base64(given["head"].as_str().unwrap());
        let head = &head[..head.len().min(MEDIA_HEAD_BYTES)];
        text(&json!(served_media_type(given["declared"].as_str().unwrap(), head)))
    });
    load("reads/files.essence").check(|case| text(&json!(media_type_essence(input(case).as_str().unwrap()))));
}

fn named(name: &str, media_type: &str, path: Option<&str>) -> String {
    let file = Named { name, path, media_type };
    safe_file_name(file, |text| text.replace("hunter2", "[REDACTED]"))
}

#[test]
fn is_the_artifacts_name_with_an_extension_its_type_has_else_the_one_it_or_its_path_had() {
    assert_eq!(named("screenshot", "image/png", None), "screenshot.png");
    assert_eq!(named("photo.JPEG", "image/jpeg", None), "photo.JPEG");
    assert_eq!(named("spec.v2", "text/markdown", None), "spec.v2.md");
    assert_eq!(named("invoice.exe", "application/pdf", None), "invoice.exe.pdf");
    assert_eq!(named("main.ts", "text/plain", None), "main.ts");
    assert_eq!(named("notes", "text/plain", None), "notes.txt");
    let path = Some("out/archive.tar.gz");
    assert_eq!(named("archive", OPAQUE_MEDIA_TYPE, path), "archive.gz");
    assert_eq!(named("blob", OPAQUE_MEDIA_TYPE, None), "blob");
    assert_eq!(named(".env", OPAQUE_MEDIA_TYPE, None), ".env");
}

#[test]
fn has_no_folder_control_character_text_direction_or_meaning_on_windows() {
    assert_eq!(named("../../etc/passwd", OPAQUE_MEDIA_TYPE, None), "passwd");
    assert_eq!(named("C:\\work\\out\\plan.md", "text/markdown", None), "plan.md");
    assert_eq!(named("a\u{0}b\r\nc\u{1b}[31m", "text/plain", None), "abc[31m.txt");
    assert_eq!(named("cod\u{202e}gpj.exe", OPAQUE_MEDIA_TYPE, None), "codgpj.exe");
    assert_eq!(named("a<b>:\"c|?*. ", "text/plain", None), "a_b___c___.txt");
    assert_eq!(named("..", "image/png", Some("/w/shot.png")), "shot.png");
    for nothing in ["", "/", "...", " . ", "\u{7}"] {
        assert_eq!(named(nothing, "image/png", None), "file.png");
    }
}

#[test]
fn holds_no_protected_value_also_one_that_only_the_clean_up_puts_together() {
    assert_eq!(named("hunter2", "text/markdown", None), "[REDACTED].md");
    assert_eq!(named("hun\u{0}ter2", "text/markdown", None), "[REDACTED].md");
    let path = Some("/hunter2/x.hunter2");
    assert_eq!(named("", OPAQUE_MEDIA_TYPE, path), "x.[REDACTED]");
}

#[test]
fn is_at_most_200_bytes_keeps_its_extension_and_is_cut_between_characters() {
    let long = named(&format!("{}.pdf", "é".repeat(300)), "application/pdf", None);
    assert_eq!(long.len(), 200);
    assert_eq!(long, format!("{}.pdf", "é".repeat(98)));
}

#[test]
fn names_as_typescript_makes_them() {
    let secrets = [json!("hunter2")];
    load("reads/files.names").check(|case| {
        let given = input(case);
        let file = Named {
            name: given["name"].as_str().unwrap(),
            path: given.get("path").and_then(Json::as_str),
            media_type: given["mediaType"].as_str().unwrap(),
        };
        let redact = |text: &str| {
            redact_execution_value(&json!(text), &secrets, false)
                .as_str()
                .unwrap()
                .to_owned()
        };
        text(&json!(safe_file_name(file, redact)))
    });
}

#[test]
fn names_say_what_a_file_is_as_in_typescript() {
    load("reads/files.of-name").check(|case| text(&json!(media_type_of_name(input(case).as_str().unwrap()))));
}

/// `text` with the values of `secrets` taken out, or nothing when that is more than `max` bytes.
fn redacted(text: &str, secrets: &[Json], max: usize) -> Option<(String, bool)> {
    let mut needles = protected_needles(secrets);
    needles.retain(|needle| !needle.is_empty());
    match redact_text_bytes(text.as_bytes(), &needles, max) {
        Redacted::Unchanged => Some((text.to_owned(), true)),
        Redacted::Changed(bytes) => Some((String::from_utf8(bytes).unwrap(), false)),
        Redacted::TooLarge => None,
    }
}

#[test]
fn is_what_redacting_the_whole_text_gives() {
    // Values that overlap, start alike or repeat, over characters of one to four bytes.
    for (text, secrets) in [
        ("aaaaaaaaaaaaaaaaaaaaaaa", json!(["aa", "aaaaa"])),
        ("xabcabcdabcdeabxxabcd", json!(["abc", "abcde", "cda"])),
        ("1, 42, true, 4242, {\"token\": \"t\"}", json!([{ "token": 42 }, true])),
        ("é€😀é€😀😀€é secrét€😀 €😀", json!(["€😀", "é secrét", "😀😀"])),
        ("no value here", json!(["absent"])),
        ("", json!(["x"])),
    ] {
        let secrets = secrets.as_array().unwrap();
        let whole = redact_execution_value(&json!(text), secrets, false);
        let (safe, _) = redacted(text, secrets, 1_000_000).unwrap();
        assert_eq!(json!(safe), whole);
    }
}

#[test]
fn says_when_there_is_nothing_to_replace_and_gives_nothing_past_the_limit() {
    assert_eq!(
        redact_text_bytes(b"plain text", &["absent".to_owned()], 100),
        Redacted::Unchanged
    );
    let secrets = [json!("a")];
    assert_eq!(redacted("aaaa", &secrets, 40), Some(("[REDACTED]".repeat(4), false)));
    assert_eq!(redacted("aaaa", &secrets, 39), None);
}

#[test]
fn finds_a_values_utf8_bytes_in_any_file_and_not_its_encoded_forms() {
    let around = |value: &[u8]| [b"\x89\xff\0", value, b"\xfe"].concat();
    let needles = ["other".to_owned(), "clé-9".to_owned()];
    assert!(holds_protected(&around("clé-9".as_bytes()), &needles));
    let utf16: Vec<u8> = "clé-9".encode_utf16().flat_map(u16::to_le_bytes).collect();
    assert!(!holds_protected(&around(&utf16), &needles));
    let base64 = orrery_js::buffer::to_base64("clé-9".as_bytes());
    assert!(!holds_protected(&around(base64.as_bytes()), &needles));
}

#[test]
fn protected_bytes_as_typescript_finds_them() {
    load("reads/files.redacted").check(|case| {
        let given = input(case);
        let secrets = given["secrets"].as_array().unwrap();
        let max = given["max"].as_u64().unwrap() as usize;
        let safe = redacted(given["text"].as_str().unwrap(), secrets, max);
        text(&safe.map_or(Json::Null, |(text, same)| json!({ "text": text, "same": same })))
    });
    load("reads/files.held").check(|case| {
        let given = input(case);
        let bytes = from_base64(given["bytes"].as_str().unwrap());
        let needles = given["needles"].as_array().unwrap().iter();
        let needles: Vec<String> = needles.map(|needle| needle.as_str().unwrap().to_owned()).collect();
        text(&json!(holds_protected(&bytes, &needles)))
    });
}

// ---------------------------------------------------------------- the bodies held between two pieces

fn body(size: usize) -> Prepared {
    Prepared::Body(Body {
        bytes: vec![0; size].into(),
        ..Body::default()
    })
}

/// Makes a body of one size, and counts how often it did.
struct Making {
    size: usize,
    times: Cell<usize>,
}

impl Making {
    fn new(size: usize) -> Self {
        Making {
            size,
            times: Cell::new(0),
        }
    }

    async fn get(&self, bodies: &PreparedBodies, key: &str, revision: &str) -> Prepared {
        let make = async || {
            self.times.set(self.times.get() + 1);
            Ok(body(self.size))
        };
        bodies.get(key, revision, make).await.unwrap()
    }
}

/// Whether both are the same bytes in memory, not just equal ones.
fn is_same(one: &Prepared, other: &Prepared) -> bool {
    match (one, other) {
        (Prepared::Body(one), Prepared::Body(other)) => Arc::ptr_eq(&one.bytes, &other.bytes),
        _ => false,
    }
}

#[test]
fn are_found_only_under_the_revision_they_were_prepared_from_and_an_older_one_is_let_go() {
    local(async {
        let bodies = PreparedBodies::new(100, 60_000);
        let first = Making::new(60);
        let one = first.get(&bodies, "a", "1").await;
        assert!(is_same(&first.get(&bodies, "a", "1").await, &one));
        assert_eq!(first.times.get(), 1);
        let second = Making::new(50);
        assert!(!is_same(&second.get(&bodies, "a", "2").await, &one));
        assert_eq!(bodies.held_bytes(), 50);
        first.get(&bodies, "a", "1").await;
        assert_eq!(first.times.get(), 2);
    });
}

#[test]
fn are_never_more_than_the_limit() {
    local(async {
        let bodies = PreparedBodies::new(100, 60_000);
        let (a, b, c, big) = (Making::new(40), Making::new(40), Making::new(40), Making::new(101));
        a.get(&bodies, "a", "1").await;
        b.get(&bodies, "b", "1").await;
        a.get(&bodies, "a", "1").await;
        c.get(&bodies, "c", "1").await;
        assert_eq!(bodies.held_bytes(), 80);
        a.get(&bodies, "a", "1").await;
        assert_eq!(a.times.get(), 1);
        b.get(&bodies, "b", "1").await;
        assert_eq!(b.times.get(), 2);
        big.get(&bodies, "big", "1").await;
        assert_eq!(bodies.held_bytes(), 80);
    });
}

#[test]
fn are_prepared_one_at_a_time_and_once_for_calls_that_come_together() {
    local(async {
        let bodies = PreparedBodies::new(100, 60_000);
        let (running, most) = (Cell::new(0), Cell::new(0));
        let slow = async |made: &Cell<usize>| -> Result<Prepared> {
            made.set(made.get() + 1);
            running.set(running.get() + 1);
            most.set(most.get().max(running.get()));
            tokio::task::yield_now().await;
            running.set(running.get() - 1);
            Ok(body(10))
        };
        let (a, b) = (Cell::new(0), Cell::new(0));
        let (failed, one, two, three) = tokio::join!(
            bodies.get("x", "1", async || Err(OrreryError::plain("unreadable"))),
            bodies.get("a", "1", || slow(&a)),
            bodies.get("a", "1", || slow(&a)),
            bodies.get("b", "1", || slow(&b)),
        );
        // A failure holds up nobody.
        assert_eq!(failed.unwrap_err().message(), "unreadable");
        assert!(is_same(&one.unwrap(), &two.unwrap()));
        three.unwrap();
        assert_eq!((most.get(), a.get(), b.get()), (1, 1, 1));
    });
}

#[test]
fn go_once_nobody_has_asked_for_a_while() {
    let wait = |ms| tokio::time::sleep(Duration::from_millis(ms));
    local_paused(async {
        let bodies = PreparedBodies::new(100, 1_000);
        Making::new(10).get(&bodies, "a", "1").await;
        wait(900).await;
        Making::new(10).get(&bodies, "a", "1").await;
        wait(900).await;
        assert_eq!(bodies.held_bytes(), 10);
        wait(101).await;
        assert_eq!(bodies.held_bytes(), 0);
    });
}
