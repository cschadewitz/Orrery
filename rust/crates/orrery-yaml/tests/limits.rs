//! Text made to hurt: anyone who may write a workflow or a template can send it.
use orrery_yaml::{Document, Error, ParseOptions, parse_value};

/// A quarter of the longest text a configuration or a workflow may have, and far more than enough.
const LONG: usize = 65_536;

/// Node runs out of stack here and throws a `RangeError`, which its callers report. The process
/// must go on in Rust too, where a stack overflow cannot be caught.
#[test]
fn deep_nesting_is_an_error_however_it_ends() {
    for open in ["- ", "? ", "[", "{a: ", "- ? ", "- ["] {
        for end in ["", "\nb\n", "\n---\nb", "\"", "]\n", ": b"] {
            let text = open.repeat(LONG / open.len() - end.len()) + end;
            let document = Document::parse(&text, ParseOptions::default());
            let read = parse_value(&text);
            assert!(
                !document.errors.is_empty() || matches!(read, Err(Error::Range(_))),
                "{open:?} {end:?}: {read:?}"
            );
        }
    }
}

/// The time for each of these must follow the length of the line, not its square.
#[test]
fn long_lines_of_quoted_words_and_of_errors_are_read() {
    let words = |word: &str| word.repeat(LONG / word.len());
    let quoted = format!("[{}]", words("\"a\", "));
    assert!(matches!(parse_value(&quoted), Ok(orrery_yaml::Value::Array(items)) if items.len() > 13_000));
    let wrong = Document::parse(&format!("[{}]", words("\"\\é\" ")), ParseOptions::default());
    assert!(wrong.errors.len() > 9_000);
    let last = wrong.errors.last().unwrap().to_string();
    assert!(last.contains('…') && last.len() < 400, "{last}");
}
