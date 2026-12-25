//! What the TypeScript answered, for tests: recorded in `rust/vectors/`, or asked for live.
//!
//! ```no_run
//! # fn sha256(text: &str) -> String { String::new() }
//! orrery_vectors::load("example/codec.sha256").check(|case| {
//!     let text: String = case.input();
//!     orrery_vectors::Answer::json(&sha256(&text))
//! });
//! ```
//!
//! A case's input and output are kept as JSON text, exactly as `JSON.stringify` wrote it, so a test
//! can compare bytes. `rust/vectors/README.md` says how to record them. A dev-dependency only:
//! nothing the daemon runs may use this crate.
//!
//! Piece: HARNESS. See rust/PORTING.md.
// This crate reads the vector files' own lines; it must not depend on what it is used to test.
#![allow(clippy::disallowed_methods)]

mod oracle;
mod scan;

use base64::Engine as _;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::fmt::Write as _;
use std::path::PathBuf;

pub use oracle::Oracle;

/// How many cases a failing `check` prints in full.
const SHOWN: usize = 5;

/// One recorded group: `load("core/templates.render")`.
pub struct Vectors {
    name: String,
    cases: Vec<Case>,
}

/// One case of a group.
#[derive(Clone, Debug, PartialEq)]
pub struct Case {
    pub name: String,
    /// The input's JSON text.
    pub input: String,
    pub answer: Answer,
}

/// What a case answers, in either language.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    /// The JSON text of the value.
    Output(String),
    /// The JSON text of what was thrown: `{"name","code"?,"message","details"?,"issues"?}`.
    Error(String),
}

/// `rust/vectors`, in this source tree.
pub fn directory() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../vectors")
}

/// Whether what `<area>/<recorder>` recorded holds on this system. Answers with paths in them are those of Linux and
/// macOS, where the vectors are recorded, and TypeScript itself answers otherwise on Windows. There the recorder must
/// have run in the same tree first: `vectors.mjs record` keeps its name in `recorded-on-windows`. A test of such
/// answers asks this and says nothing on a Windows machine where it has not.
pub fn recorded_here(recorder: &str) -> bool {
    if !cfg!(windows) {
        return true;
    }
    let names = std::fs::read_to_string(directory().join("recorded-on-windows")).unwrap_or_default();
    let here = names.lines().any(|name| name == recorder);
    if !here {
        eprintln!("skipped: run `node --import tsx rust/tools/vectors.mjs record {recorder}` on this machine first");
    }
    here
}

/// The cases recorded for `<area>/<recorder>.<group>`. Panics when there are none: a test without
/// its vectors must not pass.
#[track_caller]
pub fn load(name: &str) -> Vectors {
    let file = directory().join(format!("{name}.jsonl"));
    let text = std::fs::read_to_string(&file).unwrap_or_else(|e| {
        let recorder = name.rsplit_once('.').map_or(name, |(recorder, _)| recorder);
        panic!(
            "{}: {e}; run `node --import tsx rust/tools/vectors.mjs record {recorder}`",
            file.display()
        )
    });
    // `\n` only: `lines` would also take a `\r` that belongs to nothing here.
    let cases = text
        .split('\n')
        .enumerate()
        .filter(|(_, line)| !line.is_empty())
        .map(|(i, line)| Case::read(line).unwrap_or_else(|e| panic!("{}:{}: {e}", file.display(), i + 1)))
        .collect::<Vec<_>>();
    assert!(!cases.is_empty(), "{}: holds no case", file.display());
    Vectors {
        name: name.to_owned(),
        cases,
    }
}

impl Vectors {
    pub fn cases(&self) -> &[Case] {
        &self.cases
    }

    /// Run every case and compare the answers as text. A thrown error is compared by what
    /// `Answer::error` states (see there). Panics with every difference counted, and the first few shown.
    #[track_caller]
    pub fn check(&self, mut run: impl FnMut(&Case) -> Answer) {
        self.compare(|case| {
            let actual = run(case);
            case.answer.difference(&actual)
        });
    }

    /// Like `check`, but compares outputs as JSON values: key order and number text may differ. Only
    /// for something that is never written to the wire, to disk or into a hash.
    #[track_caller]
    pub fn check_values(&self, mut run: impl FnMut(&Case) -> Answer) {
        self.compare(|case| {
            let actual = run(case);
            match (&case.answer, &actual) {
                (Answer::Output(expected), Answer::Output(output)) if value(expected) == value(output) => None,
                (expected, actual) => expected.difference(actual),
            }
        });
    }

    #[track_caller]
    fn compare(&self, mut difference: impl FnMut(&Case) -> Option<String>) {
        let failed: Vec<(&Case, String)> = self
            .cases
            .iter()
            .filter_map(|case| Some((case, difference(case)?)))
            .collect();
        if failed.is_empty() {
            return;
        }
        let mut report = format!(
            "{}: {} of {} cases differ from TypeScript",
            self.name,
            failed.len(),
            self.cases.len()
        );
        for (case, difference) in failed.iter().take(SHOWN) {
            let _ = write!(
                report,
                "\n\n--- {}\ninput: {}\n{difference}",
                case.name,
                clip(&case.input)
            );
        }
        if failed.len() > SHOWN {
            let names: Vec<&str> = failed[SHOWN..].iter().map(|(case, _)| case.name.as_str()).collect();
            let _ = write!(report, "\n\nalso: {}", clip(&names.join(", ")));
        }
        panic!("{report}");
    }
}

impl Case {
    /// A line of a vector file, or an oracle's answer to `input`.
    fn read(line: &str) -> Result<Self, String> {
        let mut name = None;
        let mut input = None;
        let mut answer = None;
        for (key, text) in scan::members(line)? {
            match key {
                "case" => name = Some(serde_json::from_str(text).map_err(|e| e.to_string())?),
                "input" => input = Some(text.to_owned()),
                "output" => answer = Some(Answer::Output(text.to_owned())),
                "error" => answer = Some(Answer::Error(text.to_owned())),
                other => return Err(format!("unknown key '{other}'")),
            }
        }
        match (name, input, answer) {
            (Some(name), Some(input), Some(answer)) => Ok(Self { name, input, answer }),
            _ => Err("a case has a name, an input, and an output or an error".to_owned()),
        }
    }

    /// The input as `T`. Panics when it is not one. Parse `self.input` with `orrery_js::json` instead
    /// where JavaScript's own reading of JSON matters, and for text with half a surrogate pair.
    #[track_caller]
    pub fn input<T: DeserializeOwned>(&self) -> T {
        serde_json::from_str(&self.input).unwrap_or_else(|e| panic!("{}: input: {e}", self.name))
    }

    /// The bytes of an input recorded from a `Buffer`.
    #[track_caller]
    pub fn input_bytes(&self) -> Vec<u8> {
        bytes(&self.input()).unwrap_or_else(|| panic!("{}: the input is not bytes", self.name))
    }
}

impl Answer {
    /// `value`, as serde writes it. Its keys come in field order and its numbers as serde prints them,
    /// so use `Answer::Output(orrery_js::json::stringify(…))` for anything but text, booleans and
    /// small integers.
    pub fn json<T: Serialize + ?Sized>(value: &T) -> Self {
        Self::Output(serde_json::to_string(value).unwrap_or_else(|e| panic!("an answer is not JSON: {e}")))
    }

    /// Bytes, as the recorder writes a `Buffer`.
    pub fn bytes(bytes: &[u8]) -> Self {
        let text = base64::engine::general_purpose::STANDARD.encode(bytes);
        Self::Output(format!(r#"{{"$":"bytes","v":"{text}"}}"#))
    }

    /// `undefined`, as the recorder writes it.
    pub fn undefined() -> Self {
        Self::Output(r#"{"$":"undefined"}"#.to_owned())
    }

    /// An `OrreryError`: its code and message, and its details as JSON text. The TypeScript error's
    /// `name` is not compared. Without a code, or without details, the TypeScript must have had none.
    pub fn error(code: Option<&str>, message: &str, details: Option<&str>) -> Self {
        let mut text = String::from("{");
        if let Some(code) = code {
            let _ = write!(text, r#""code":{},"#, quoted(code));
        }
        let _ = write!(text, r#""message":{}"#, quoted(message));
        if let Some(details) = details {
            let _ = write!(text, r#","details":{details}"#);
        }
        text.push('}');
        Self::Error(text)
    }

    /// The output as `T`. Panics on an error, and when the output is not a `T`.
    #[track_caller]
    pub fn output<T: DeserializeOwned>(&self) -> T {
        match self {
            Self::Output(text) => serde_json::from_str(text).unwrap_or_else(|e| panic!("output: {e}")),
            Self::Error(text) => panic!("the TypeScript threw {text}"),
        }
    }

    /// Why `actual` is not this answer.
    fn difference(&self, actual: &Self) -> Option<String> {
        let (expected, actual) = match (self, actual) {
            (Self::Output(expected), Self::Output(actual)) => (expected.clone(), actual.clone()),
            (Self::Error(expected), Self::Error(actual)) => (compared(expected), compared(actual)),
            (Self::Output(expected), Self::Error(actual)) => {
                return Some(format!("expected: {}\nthrew:    {}", clip(expected), clip(actual)));
            }
            (Self::Error(expected), Self::Output(actual)) => {
                return Some(format!(
                    "expected to throw: {}\nanswered: {}",
                    clip(expected),
                    clip(actual)
                ));
            }
        };
        (expected != actual).then(|| explain(&expected, &actual))
    }
}

/// An error's text without its `name`, which Rust errors do not have.
fn compared(error: &str) -> String {
    let members = scan::members(error).unwrap_or_else(|e| panic!("an error is not a JSON object: {e}: {error}"));
    let kept: Vec<String> = members
        .into_iter()
        .filter(|(key, _)| *key != "name")
        .map(|(key, text)| format!("{}:{text}", quoted(key)))
        .collect();
    format!("{{{}}}", kept.join(","))
}

fn quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|e| panic!("text is not JSON: {e}"))
}

/// The bytes in `{"$":"bytes","v":"…"}`.
fn bytes(value: &Value) -> Option<Vec<u8>> {
    (value.get("$")?.as_str()? == "bytes").then_some(())?;
    base64::engine::general_purpose::STANDARD
        .decode(value.get("v")?.as_str()?)
        .ok()
}

fn value(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|e| panic!("not JSON: {e}: {}", clip(text)))
}

/// Both texts, and for long ones a diff of their lines. Text that JSON escapes is unescaped first,
/// so a rendered template or a YAML file reads as itself.
fn explain(expected: &str, actual: &str) -> String {
    if expected.len() + actual.len() < 400 {
        return format!("expected: {expected}\nactual:   {actual}");
    }
    let readable = |text: &str| match serde_json::from_str::<Value>(text) {
        Ok(Value::String(text)) => text,
        Ok(other) => serde_json::to_string_pretty(&other).unwrap_or_else(|_| text.to_owned()),
        Err(_) => text.to_owned(),
    };
    let (left, right) = (readable(expected), readable(actual));
    if left == right {
        // The same value, written differently: say where.
        let at = expected.bytes().zip(actual.bytes()).take_while(|(a, b)| a == b).count();
        let from = (0..=at.saturating_sub(40))
            .rev()
            .find(|i| expected.is_char_boundary(*i) && actual.is_char_boundary(*i))
            .unwrap_or(0);
        return format!(
            "the same value, but the text differs at byte {at}:\nexpected: …{}\nactual:   …{}",
            clip(&expected[from..]),
            clip(&actual[from..])
        );
    }
    similar::TextDiff::from_lines(left.as_str(), right.as_str())
        .unified_diff()
        .header("typescript", "rust")
        .to_string()
}

fn clip(text: &str) -> String {
    const MOST: usize = 600;
    match text.char_indices().nth(MOST) {
        Some((end, _)) => format!("{}… ({} bytes)", &text[..end], text.len()),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recorded_group_is_read_as_written() {
        let echo = load("example/codec.echo");
        assert_eq!(echo.cases().len(), 10);
        // Every echo answers its own input, half a surrogate pair included.
        echo.check(|case| Answer::Output(case.input.clone()));
        let plain = &echo.cases()[0];
        assert_eq!(plain.name, "plain");
        assert_eq!(plain.input, r#"{"2":"two","10":"ten","b":1,"a":[true,null,"x"]}"#);
        let case = |name: &str| echo.cases().iter().find(|c| c.name == name).expect("case");
        assert_eq!(case("bytes").input_bytes(), [0, 255, 10]);
        assert_eq!(case("bytes").answer, Answer::bytes(&[0, 255, 10]));
        assert_eq!(case("nothing").answer, Answer::undefined());
        assert_eq!(
            case("text").input::<String>(),
            "quote \" slash \\ tab \t line \u{2028} é 🐋 {\"output\":1}"
        );
        assert_eq!(case("numbers").input::<Vec<f64>>()[5], f64::MAX);
    }

    #[test]
    fn errors_are_compared_without_their_name() {
        load("example/codec.refusal").check(|case| {
            if case.name == "coded" {
                Answer::error(Some("CONFIG_INVALID"), "refused", Some(r#"{"reason":"example"}"#))
            } else {
                Answer::error(None, "not an Orrery error", None)
            }
        });
    }

    fn report(run: impl FnMut(&Case) -> Answer + std::panic::UnwindSafe, name: &str) -> String {
        let vectors = load(name);
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| vectors.check(run)));
        *panic
            .expect_err("the check passed")
            .downcast::<String>()
            .expect("a message")
    }

    #[test]
    fn a_wrong_answer_is_shown_with_its_input() {
        let text = report(|_| Answer::json("0"), "example/codec.sha256");
        assert!(text.starts_with("example/codec.sha256: 21 of 21 cases differ from TypeScript"));
        assert!(text.contains(
            "--- empty\ninput: \"\"\nexpected: \"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\"\nactual:   \"0\""
        ));
        assert!(text.contains("also: 6, 7"));
    }

    #[test]
    fn an_error_is_not_an_output() {
        let text = report(|_| Answer::undefined(), "example/codec.refusal");
        assert!(text.contains("expected to throw: {\"name\":\"OrreryError\""));
        let wrong_details = report(
            |_| Answer::error(Some("CONFIG_INVALID"), "refused", None),
            "example/codec.refusal",
        );
        assert!(wrong_details.contains("2 of 2"));
    }

    #[test]
    fn long_differences_are_shown_as_a_diff() {
        let lines = |changed: &str| {
            let mut text: Vec<String> = (0..60).map(|i| format!("line {i}")).collect();
            text[30] = changed.to_owned();
            quoted(&text.join("\n"))
        };
        let shown = explain(&lines("was"), &lines("is"));
        assert!(shown.contains("-was\n+is"), "{shown}");
        assert!(!shown.contains("line 5\n"), "{shown}");
        let spaced = format!("[{}1]", "0,".repeat(200));
        let loose = format!("[{}1 ]", "0,".repeat(200));
        assert!(explain(&spaced, &loose).contains("the same value, but the text differs at byte 402"));
    }

    #[test]
    #[should_panic(expected = "vectors.mjs record example/missing")]
    fn missing_vectors_do_not_pass() {
        load("example/missing.group");
    }
}
