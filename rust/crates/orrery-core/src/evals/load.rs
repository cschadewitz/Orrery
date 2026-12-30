//! Read eval suites (#2464) from the workspace's `evals/` directory.

use indexmap::IndexMap;
use orrery_base::{ErrorCode, OrreryError, Result, node_path};
use orrery_js::json::{self, Exotic, Value};
use orrery_js::string::{self, compare};
use orrery_model::workflow::ValidationIssue;
use orrery_model::{EVAL_SUITE_BYTES, EVAL_SUITE_PATTERNS, EVAL_SUITE_SCHEMA, EvalSuite};
use serde_json::json;

use crate::util::fs::read_text;
use crate::util::glob::expand_patterns;
use crate::util::hash::sha256;

fn invalid(source_name: &str, message: &str, issues: &[ValidationIssue]) -> OrreryError {
    OrreryError::new(ErrorCode::EvalInvalid, format!("{source_name}: {message}"))
        .with_details(json!({ "issues": issues }))
}

/// Where a parser gave up, and nothing else it said. Both parsers quote the text around the fault,
/// which may be a value nobody has yet been able to tell is protected, so their message is dropped
/// and the error is not kept as a cause.
fn where_it_broke(at: Option<(usize, usize)>) -> String {
    match at {
        Some((line, column)) => format!("the text cannot be read at line {line}, column {column}"),
        None => "the text cannot be read".to_owned(),
    }
}

/// The line and column of the `position` that a JSON error names, where it does.
fn json_position(message: &str, text: &str) -> Option<(usize, usize)> {
    let position = orrery_js::regexp!(r"\bposition (\d+)\b").exec(message)?;
    let position: usize = position.get(1)?.parse().ok()?;
    let before = &text[..string::byte_offset(text, position)];
    let line = before.rsplit('\n').next().unwrap_or_default();
    Some((before.matches('\n').count() + 1, string::len(line) + 1))
}

fn read_document(text: &str, source_name: &str) -> std::result::Result<Value, String> {
    if source_name.ends_with(".json") {
        return json::parse(text).map_err(|error| where_it_broke(json_position(&error.to_string(), text)));
    }
    let read = orrery_yaml::parse_value(text).map(orrery_yaml::Value::into_json);
    read.map_err(|error| {
        where_it_broke(match error {
            orrery_yaml::Error::Parse(error) => error.line_pos,
            _ => None,
        })
    })
}

/// A suite's text as a suite. Fails with `EVAL_INVALID`, whose `details.issues` name each problem by
/// path. `source_name` is only for messages, `<inline>` where there is no file.
pub fn parse_eval_suite(text: &str, source_name: &str) -> Result<EvalSuite> {
    if string::byte_len(text) > EVAL_SUITE_BYTES as usize {
        let message = format!("a suite is at most {EVAL_SUITE_BYTES} bytes");
        let issues = [ValidationIssue::new("", message)];
        return Err(invalid(source_name, "the suite is too large", &issues));
    }
    let raw = read_document(text, source_name)
        .map_err(|message| invalid(source_name, "cannot be parsed", &[ValidationIssue::new("", message)]))?;
    EVAL_SUITE_SCHEMA.read(&raw).map_err(|error| {
        let issues = error.issues.iter().map(|issue| {
            let path: Vec<String> = issue.path.iter().map(ToString::to_string).collect();
            ValidationIssue::new(path.join("."), &issue.message)
        });
        let issues: Vec<ValidationIssue> = issues.collect();
        invalid(source_name, "does not match the suite format", &issues)
    })
}

/// One file found in `evals/`: a suite, or why it is not one. A broken file never hides the others.
#[derive(Clone, Debug)]
pub struct EvalSuiteFile {
    pub file: String,
    pub suite: Result<EvalSuite>,
}

/// Every suite file under `base_dir`, in file order. Two files with one id are both refused: which of
/// them ran would depend on their names. Synchronous, as `expand_patterns` is.
pub fn load_eval_suites(base_dir: &str) -> Result<Vec<EvalSuiteFile>> {
    let patterns: Vec<String> = EVAL_SUITE_PATTERNS
        .iter()
        .map(|pattern| (*pattern).to_owned())
        .collect();
    let mut files = expand_patterns(&patterns, base_dir)?;
    files.sort_by(|a, b| compare(a, b));
    let read = |file: String| EvalSuiteFile {
        suite: load_suite(&file),
        file,
    };
    let mut found: Vec<EvalSuiteFile> = files.into_iter().map(read).collect();
    let mut counts: IndexMap<String, usize> = IndexMap::new();
    for suite in found.iter().filter_map(|found| found.suite.as_ref().ok()) {
        *counts.entry(suite.id.clone()).or_default() += 1;
    }
    for EvalSuiteFile { file, suite } in &mut found {
        let Some((id, count)) = suite.as_ref().ok().and_then(|suite| counts.get_key_value(&suite.id)) else {
            continue;
        };
        if *count > 1 {
            let issue = ValidationIssue::new("id", format!("\"{id}\" is used by {count} files"));
            let name = node_path::basename(file);
            *suite = Err(invalid(name, "another file has the same id", &[issue]));
        }
    }
    Ok(found)
}

fn load_suite(file: &str) -> Result<EvalSuite> {
    let name = node_path::basename(file);
    let text = read_text(file).map_err(|error| {
        let why = error.errno().unwrap_or("unknown");
        let issue = ValidationIssue::new("", format!("the file cannot be read ({why})"));
        invalid(name, "cannot be read", &[issue])
    })?;
    let suite = parse_eval_suite(&text, name)?;
    let extension = node_path::extname(file);
    if name.strip_suffix(extension) != Some(&*suite.id) {
        let message = format!("is \"{0}\", so the file must be named {0}{extension}", suite.id);
        let issue = ValidationIssue::new("id", message);
        return Err(invalid(name, "the id and the file name differ", &[issue]));
    }
    Ok(suite)
}

/// JSON with every object's keys sorted, so equal content is equal text.
fn canonical(value: &Value, out: &mut String) {
    let undefined = |value: &Value| Exotic::of(value) == Some(Exotic::Undefined);
    let list = |out: &mut String, items: &[Value]| {
        out.push('[');
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            canonical(if undefined(item) { &Value::Null } else { item }, out);
        }
        out.push(']');
    };
    let fields = |out: &mut String, fields: &json::Map<String, Value>| {
        let mut fields: Vec<_> = fields.iter().filter(|(_, value)| !undefined(value)).collect();
        fields.sort_by(|(a, _), (b, _)| compare(a, b));
        out.push('{');
        for (i, (name, value)) in fields.into_iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&json::quote(name));
            out.push(':');
            canonical(value, out);
        }
        out.push('}');
    };
    match value {
        Value::Array(items) => list(out, items),
        // A date, or something else with a class of its own: only what `Object.entries` finds in it.
        Value::Object(_) if matches!(Exotic::of(value), Some(Exotic::Instance(_))) => {
            fields(out, &Exotic::own_fields(value).unwrap_or_default());
        }
        Value::Object(entries) if Exotic::of(value).is_none() => fields(out, entries),
        _ => out.push_str(&json::stringify(value)),
    }
}

/// What a suite says, as a digest: the same for a file whose comments or key order changed.
pub fn eval_suite_revision(suite: &EvalSuite) -> String {
    let mut text = String::new();
    canonical(&json::to_value(suite), &mut text);
    format!("sha256:{}", sha256(&text))
}

/// A judge's rubric, as a digest, for its grades to name.
pub fn eval_rubric_revision(rubric: &str) -> String {
    format!("sha256:{}", sha256(rubric))
}
