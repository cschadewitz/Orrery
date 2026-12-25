//! Errors and warnings, with the text the npm package gives them.

use crate::js;
use orrery_js::string::{from_units, units};
use std::fmt;

/// Where in the source an error is, as byte offsets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ErrorPos {
    pub start: usize,
    pub(crate) end: ErrorEnd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ErrorEnd {
    At(usize),
    /// One UTF-16 unit after the start.
    Next,
}

impl ErrorPos {
    pub(crate) fn at(offset: usize) -> Self {
        Self {
            start: offset,
            end: ErrorEnd::Next,
        }
    }

    pub(crate) fn range(start: usize, end: usize) -> Self {
        Self {
            start,
            end: ErrorEnd::At(end),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCode {
    AliasProps,
    BadAlias,
    BadCollectionType,
    BadDirective,
    BadDqEscape,
    BadIndent,
    BadPropOrder,
    BadScalarStart,
    BlockAsImplicitKey,
    BlockInFlow,
    DuplicateKey,
    Impossible,
    KeyOver1024Chars,
    MissingChar,
    MultilineImplicitKey,
    MultipleAnchors,
    MultipleDocs,
    MultipleTags,
    ResourceExhaustion,
    TabAsIndent,
    TagResolveFailed,
    UnexpectedToken,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AliasProps => "ALIAS_PROPS",
            Self::BadAlias => "BAD_ALIAS",
            Self::BadCollectionType => "BAD_COLLECTION_TYPE",
            Self::BadDirective => "BAD_DIRECTIVE",
            Self::BadDqEscape => "BAD_DQ_ESCAPE",
            Self::BadIndent => "BAD_INDENT",
            Self::BadPropOrder => "BAD_PROP_ORDER",
            Self::BadScalarStart => "BAD_SCALAR_START",
            Self::BlockAsImplicitKey => "BLOCK_AS_IMPLICIT_KEY",
            Self::BlockInFlow => "BLOCK_IN_FLOW",
            Self::DuplicateKey => "DUPLICATE_KEY",
            Self::Impossible => "IMPOSSIBLE",
            Self::KeyOver1024Chars => "KEY_OVER_1024_CHARS",
            Self::MissingChar => "MISSING_CHAR",
            Self::MultilineImplicitKey => "MULTILINE_IMPLICIT_KEY",
            Self::MultipleAnchors => "MULTIPLE_ANCHORS",
            Self::MultipleDocs => "MULTIPLE_DOCS",
            Self::MultipleTags => "MULTIPLE_TAGS",
            Self::ResourceExhaustion => "RESOURCE_EXHAUSTION",
            Self::TabAsIndent => "TAB_AS_INDENT",
            Self::TagResolveFailed => "TAG_RESOLVE_FAILED",
            Self::UnexpectedToken => "UNEXPECTED_TOKEN",
        }
    }
}

/// An error or warning in the source text. `message` ends with the line, the column and the line itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    pub code: ErrorCode,
    pub message: String,
    pub pos: ErrorPos,
    /// One-based line and column of the start, the column in UTF-16 units.
    pub line_pos: Option<(usize, usize)>,
}

/// Anything the package throws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// `YAMLParseError`
    Parse(ParseError),
    /// `Error`
    General(String),
    /// `ReferenceError`
    Reference(String),
    /// `RangeError`
    Range(String),
    /// `TypeError`
    Type(String),
}

impl Error {
    /// The error's `name`.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Parse(_) => "YAMLParseError",
            Self::General(_) => "Error",
            Self::Reference(_) => "ReferenceError",
            Self::Range(_) => "RangeError",
            Self::Type(_) => "TypeError",
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Parse(error) => &error.message,
            Self::General(message) | Self::Reference(message) | Self::Range(message) | Self::Type(message) => message,
        }
    }

    pub(crate) fn too_deep() -> Self {
        Self::Range(TOO_DEEP.to_owned())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for Error {}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ParseError {}

impl From<ParseError> for Error {
    fn from(error: ParseError) -> Self {
        Self::Parse(error)
    }
}

/// What V8 says when the package's recursion runs out of stack. Node gives up between 800 and
/// 1,000 levels of nesting; this crate stops at a fixed depth, so untrusted text can never end
/// the process.
pub(crate) const TOO_DEEP: &str = "Maximum call stack size exceeded";
pub(crate) const MAX_DEPTH: usize = 800;

/// Run one level of a recursion that follows the document's nesting.
pub(crate) fn with_stack<T>(f: impl FnOnce() -> T) -> T {
    stacker::maybe_grow(128 * 1024, 2 * 1024 * 1024, f)
}

struct LinePos {
    line: usize,
    col: usize,
}

/// `line_starts` holds what the parser reported, which leaves out line breaks inside some
/// invalid tokens, so it is not recomputed here.
fn line_pos(src: &str, line_starts: &[usize], offset: usize) -> LinePos {
    let low = line_starts.partition_point(|start| *start < offset);
    if line_starts.get(low) == Some(&offset) {
        return LinePos { line: low + 1, col: 1 };
    }
    let Some(start) = low.checked_sub(1).and_then(|i| line_starts.get(i)) else {
        return LinePos { line: 0, col: offset };
    };
    // Past the end of the text, each position still counts as one.
    let end = offset.min(src.len());
    let start = (*start).min(end);
    LinePos {
        line: low,
        col: js::utf16_len_bytes(&src.as_bytes()[start..end]) + (offset - end) + 1,
    }
}

fn end_line_pos(src: &str, line_starts: &[usize], pos: ErrorPos, start: &LinePos) -> LinePos {
    match pos.end {
        ErrorEnd::At(offset) => line_pos(src, line_starts, offset),
        ErrorEnd::Next if line_starts.contains(&(pos.start + 1)) => line_pos(src, line_starts, pos.start + 1),
        ErrorEnd::Next => LinePos {
            line: start.line,
            col: start.col + 1,
        },
    }
}

pub(crate) fn prettify(error: &mut ParseError, src: &str, line_starts: &[usize]) {
    let start = line_pos(src, line_starts, error.pos.start);
    let end = end_line_pos(src, line_starts, error.pos, &start);
    let LinePos { line, col } = start;
    error.line_pos = Some((line, col));
    error.message.push_str(&format!(" at line {line}, column {col}"));
    let line_at = |index: usize| -> &str {
        let from = line_starts.get(index).copied().unwrap_or(0).min(src.len());
        let to = line_starts.get(index + 1).copied().unwrap_or(src.len()).min(src.len());
        src.get(from..to.max(from)).unwrap_or("")
    };
    let Some(index) = line.checked_sub(1) else { return };
    let ellipsis = 0x2026;
    let mut ci = col as i64 - 1;
    let mut text = units(line_at(index).trim_end_matches(['\n', '\r']));
    // Trim to max 80 chars, keeping col position near the middle
    if ci >= 60 && text.len() > 80 {
        let trim_start = (ci - 39).min(text.len() as i64 - 79);
        let mut trimmed = vec![ellipsis];
        trimmed.extend_from_slice(&text[trim_start as usize..]);
        text = trimmed;
        ci -= trim_start - 1;
    }
    if text.len() > 80 {
        text.truncate(79);
        text.push(ellipsis);
    }
    // Include previous line in context if pointing at line start
    let space = u16::from(b' ');
    if line > 1 && text.iter().take(ci.max(0) as usize).all(|c| *c == space) {
        // Regexp won't match if start is trimmed
        let mut previous = units(line_at(index - 1));
        if previous.len() > 80 {
            previous.truncate(79);
            previous.extend([ellipsis, u16::from(b'\n')]);
        }
        previous.extend_from_slice(&text);
        text = previous;
    }
    if text.iter().any(|c| *c != space) {
        let mut count = 1;
        if end.line == line && end.col > col {
            count = (end.col as i64 - col as i64).min(80 - ci).max(1);
        }
        let pointer = " ".repeat(ci.max(0) as usize) + &"^".repeat(count as usize);
        error
            .message
            .push_str(&format!(":\n\n{}\n{pointer}\n", from_units(&text)));
    }
}
