//! packages/core/test/credential-text.test.ts

use std::time::{Duration, Instant};

use orrery_core::credential_text::{credential_spans, redact_credentials};
use orrery_js::regexp;

#[test]
fn a_recognizable_credential_is_hidden_and_nothing_beside_it() {
    for (name, text, expected) in [
        (
            "a token among words",
            "use eyJhbGci.eyJzdWIi.c2ln now",
            "use [REDACTED] now",
        ),
        ("a token glued to a word", "xeyJhbGci.eyJzdWIi.c2ln", "x[REDACTED]"),
        ("a token after another part", "a.eyJhbGci.eyJzdWIi.c2ln", "a.[REDACTED]"),
        (
            "a token that starts at the second part",
            "eyJa.eyJb.eyJc.d",
            "[REDACTED].d",
        ),
        (
            "a first part that only looks like one",
            "eyJ.eyJb.eyJc.d",
            "eyJ.[REDACTED]",
        ),
        ("two parts only", "eyJhbGci.eyJzdWIi", "eyJhbGci.eyJzdWIi"),
        ("a provider key", "key sk-abcdefghijklmnop0123", "key [REDACTED]"),
        // Not in the TypeScript's: a text is bytes here.
        (
            "beside other letters",
            "ä🔑sk-abcdefghijklmnop0123é eyJä.eyJb.c",
            "ä🔑[REDACTED]é eyJä.eyJb.c",
        ),
    ] {
        assert_eq!(redact_credentials(text), expected, "{name}");
    }
}

/// What the recognizer means, as the one expression it replaced: right on short text, slow on long.
#[test]
fn it_finds_exactly_what_the_single_expression_finds() {
    let reference = regexp!(
        r"(?:sk-(?:proj-)?[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9_]{16,}|github_pat_[A-Za-z0-9_]{16,}|xox[baprs]-[A-Za-z0-9-]{10,}|eyJ[A-Za-z0-9_-]+\.eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+)",
        "g"
    );
    let pieces: [&str; 17] = [
        "eyJ",
        "eyJ",
        ".",
        ".",
        "a",
        "-",
        " ",
        "sk-",
        "ghp_",
        "xoxb-",
        "github_pat_",
        "0123456789abcdef",
        // Beyond the TypeScript's: keys just long enough, and just not.
        "proj-",
        "012345678",
        "xoxe-",
        "_",
        "é",
    ];
    let mut seed: u64 = 1;
    let mut next = || {
        seed = seed * 48271 % 2_147_483_647;
        seed as usize
    };
    let mut found = 0;
    for _ in 0..40_000 {
        let text: String = (0..=next() % 14).map(|_| pieces[next() % pieces.len()]).collect();
        let expected: Vec<_> = reference
            .match_all(&text)
            .into_iter()
            .map(|found| found.bytes)
            .collect();
        found += expected.len();
        assert_eq!(credential_spans(&text), expected, "{text}");
    }
    assert!(found > 5_000, "{found}");
}

#[test]
fn a_long_text_is_read_in_one_pass() {
    for (name, text) in [
        ("one long part", "eyJ".repeat(87_000)),
        ("a long second part", format!("eyJa.{}", "eyJ".repeat(87_000))),
        ("many short parts", "eyJa.".repeat(52_000)),
        ("many short keys", "sk-012345678901234 ".repeat(20_000)),
    ] {
        let started = Instant::now();
        credential_spans(&text);
        // The single expression took over ten seconds on the first two.
        assert!(started.elapsed() < Duration::from_secs(1), "{name}");
    }
}
