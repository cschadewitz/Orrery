//! YAML 1.2 with the comment-preserving document edits of the npm `yaml` package.
//!
//! Piece: CONFIG. See rust/PORTING.md.
//!
//! A port of `yaml` 2.9.1: the same values, the same text, the same errors. What Orrery does not use
//! is left out: custom tags, JSON and failsafe schemas, streams, revivers and replacers.
//!
//! | npm `yaml` | Here |
//! | --- | --- |
//! | `parse(text)` | [`parse`], or [`parse_value`] for a value that is not JSON's |
//! | `stringify(value)` | [`stringify`] |
//! | `parseDocument(text)`, `new Document(value)` | [`Document::parse`], [`Document::new`] |
//! | `document.setIn(path, value)`, `String(document)` | [`Document::set_in`], [`Document::write`] |
//! | `isMap(node)`, `node.items` | [`Node::as_map`], `map.borrow().items` |
//!
//! # Where it differs
//!
//! - Text nested more than 800 levels deep is an error. Node runs out of stack between 800 and 1,000.
//! - Positions are byte offsets. Line and column in messages are JavaScript's.
//! - A value written twice is written out twice. The package writes `&a1` and `*a1` when the two are
//!   the same JavaScript object.
//! - A collection that holds an alias to itself is an error. JavaScript makes a circular object.

mod compose;
mod directives;
mod document;
mod error;
mod js;
mod nodes;
mod parse;
mod schema;
mod stringify;
mod to_js;
mod value;
mod visit;

pub use document::{Document, ParseOptions, WriteOptions};
pub use error::{Error, ErrorCode, ErrorPos, ParseError};
pub use nodes::{
    Alias, AliasData, Format, Key, MapData, MapKind, Meta, Node, Pair, Range, Scalar, ScalarData, ScalarType, SeqData,
    SeqKind, YamlMap, YamlSeq,
};
pub use parse::cst::{SourceToken, SrcItem, SrcToken, TokenType};
pub use value::{Object, Value};

use orrery_base::OrreryError;
use orrery_js::json;

impl From<Error> for OrreryError {
    fn from(error: Error) -> Self {
        Self::foreign(error)
    }
}

/// `parse(text)`: the value of a text with one document. What JSON has no form for (`.nan`, a date)
/// is a [`json::Exotic`].
pub fn parse(text: &str) -> Result<json::Value, OrreryError> {
    Ok(parse_value(text)?.into_json())
}

/// [`parse`], with every value the package can give. The error is the first one in the text.
///
/// The package also hands its warnings to `process.emitWarning`, and Node prints them with the line of the
/// text: an unknown tag, a `%` directive it does not know. Here nobody hears them. They are in
/// [`Document::warnings`].
pub fn parse_value(text: &str) -> Result<Value, Error> {
    let mut document = Document::parse(text, ParseOptions::default());
    if document.errors.is_empty() {
        document.to_js()
    } else {
        Err(document.errors.swap_remove(0).into())
    }
}

/// `stringify(value)`: the text ends with a line break.
pub fn stringify(value: &json::Value) -> String {
    match Document::new(value).write() {
        Ok(text) => text,
        // The writer's errors are about anchors, tags and sets, and a JSON value has none.
        Err(error) => unreachable!("a JSON value could not be written as YAML: {error}"),
    }
}
