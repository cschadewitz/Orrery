//! Newline-delimited JSON files. Every JSONL reader and writer goes through here so blank-line, CRLF
//! and missing-file handling stay consistent between the event log, the artifact index and the test
//! fixtures.

use std::path::Path;

use orrery_base::OrreryError;
use orrery_js::string::trim;
use serde_json::Value;

use super::fs;

/// Split JSONL text into its non-blank lines, trimmed. Whitespace-only lines are skipped and a
/// trailing `\r` is tolerated so CRLF files read the same as LF ones. Use this when a caller wants
/// to inspect the raw line before paying for a parse.
pub fn split_jsonl_lines(text: &str) -> impl Iterator<Item = &str> {
    text.split('\n').map(trim).filter(|line| !line.is_empty())
}

/// What to do with a line that is not JSON: typically the torn tail a process left behind when it
/// died mid-append. With a handler the line is given to it and skipped; without one the read fails.
/// Only malformed JSON goes there: a well-formed record the parser rejects still fails, because that
/// is a schema problem, not a damaged file.
pub type OnCorrupt<'a> = Option<&'a mut dyn FnMut(&str, &OrreryError)>;

/// Parse one line as produced by [`split_jsonl_lines`]; `None` when it is corrupt and `on_corrupt`
/// absorbed it.
pub fn parse_jsonl_line<T>(
    line: &str,
    parse: impl FnOnce(Value) -> Result<T, OrreryError>,
    on_corrupt: &mut OnCorrupt<'_>,
) -> Result<Option<T>, OrreryError> {
    match orrery_js::json::parse(line).map_err(OrreryError::foreign) {
        Ok(raw) => parse(raw).map(Some),
        Err(error) => match on_corrupt {
            Some(handler) => {
                handler(line, &error);
                Ok(None)
            }
            None => Err(error),
        },
    }
}

/// Parse JSONL text into records, with the same line handling as [`split_jsonl_lines`].
pub fn parse_jsonl<T>(
    text: &str,
    mut parse: impl FnMut(Value) -> Result<T, OrreryError>,
    mut on_corrupt: OnCorrupt<'_>,
) -> Result<Vec<T>, OrreryError> {
    let mut out = Vec::new();
    for line in split_jsonl_lines(text) {
        out.extend(parse_jsonl_line(line, &mut parse, &mut on_corrupt)?);
    }
    Ok(out)
}

/// The text of a JSONL file. A missing file reads as empty.
fn read_text(file: &Path) -> Result<String, OrreryError> {
    match fs::read_text(file) {
        Err(error) if fs::is_fs_code(&error, "ENOENT") => Ok(String::new()),
        other => other,
    }
}

/// Read a JSONL file's non-blank lines without parsing them. A missing file reads as empty.
pub fn read_jsonl_lines(file: &Path) -> Result<Vec<String>, OrreryError> {
    Ok(split_jsonl_lines(&read_text(file)?).map(str::to_owned).collect())
}

/// Read and parse a JSONL file. A missing file reads as empty.
pub fn read_jsonl<T>(
    file: &Path,
    parse: impl FnMut(Value) -> Result<T, OrreryError>,
    on_corrupt: OnCorrupt<'_>,
) -> Result<Vec<T>, OrreryError> {
    parse_jsonl(&read_text(file)?, parse, on_corrupt)
}

/// Append one record as a single line. The parent directory must exist.
///
/// This is a plain append, which keeps *one* process's lines whole and in order but says nothing
/// about two processes appending to the same file: one line may take several `write` calls, and the
/// kernel only positions each call atomically. Callers that share a file across processes serialise
/// their appends themselves: the store's `JsonlLogDir` takes a lock file around every append for
/// exactly that reason.
pub fn append_jsonl<T: serde::Serialize + ?Sized>(file: &Path, value: &T) -> Result<(), OrreryError> {
    use std::io::Write as _;
    let mut line = orrery_js::json::stringify(value);
    line.push('\n');
    std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(file)
        .and_then(|mut out| out.write_all(line.as_bytes()))
        .map_err(|error| fs::node_error(&error, "open", file))
}
