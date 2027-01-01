//! A document: its content, the comments around it, and what was wrong with its text
//! (`doc/Document.js`).

use crate::compose::compose_first;
use crate::directives::Directives;
use crate::error::{Error, ParseError, prettify};
use crate::nodes::{Alias, Key, Node, Pair, Range};
use crate::parse::parse_cst;
use crate::schema::{Schema, SchemaRef, Version};
use crate::stringify::stringify_document;
use crate::to_js::to_js;
use crate::value::Value;
use crate::visit::visit;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, Default)]
pub struct ParseOptions {
    /// Keep the source token of each node and pair, for edits of the text itself.
    pub keep_source_tokens: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct WriteOptions {
    /// Where the writer folds long lines. `0` never folds.
    pub line_width: usize,
}

impl Default for WriteOptions {
    fn default() -> Self {
        Self { line_width: 80 }
    }
}

#[derive(Debug)]
pub struct Document {
    /// `Node::NULL` when there is none.
    pub contents: Node,
    /// A comment before the document.
    pub comment_before: Option<String>,
    /// A comment immediately after the document.
    pub comment: Option<String>,
    /// Errors encountered during parsing. A document that has one cannot be written.
    pub errors: Vec<ParseError>,
    /// Warnings encountered during parsing.
    pub warnings: Vec<ParseError>,
    pub range: Option<Range>,
    pub(crate) directives: Directives,
    pub(crate) schema: SchemaRef,
}

impl Default for Document {
    fn default() -> Self {
        Self::with(Directives::new(Version::V1_2), Schema::new(Version::V1_2))
    }
}

fn no_collection() -> Error {
    Error::General("Expected a YAML collection as document contents".to_owned())
}

impl Document {
    pub(crate) fn with(mut directives: Directives, schema: SchemaRef) -> Self {
        directives.version = schema.version();
        Self {
            contents: Node::NULL,
            comment_before: None,
            comment: None,
            errors: Vec::new(),
            warnings: Vec::new(),
            range: None,
            directives,
            schema,
        }
    }

    /// `new Document(value)`
    pub fn new(value: impl Into<Value>) -> Self {
        let mut doc = Self::default();
        doc.contents = match value.into() {
            Value::Undefined => Node::NULL,
            value => doc.create_node(value),
        };
        doc
    }

    /// `parseDocument(text)`. What is wrong with the text is in `errors`.
    pub fn parse(text: &str, options: ParseOptions) -> Self {
        let cst = Rc::new(parse_cst(text));
        let mut doc = compose_first(cst.clone(), options.keep_source_tokens);
        for error in doc.errors.iter_mut().chain(&mut doc.warnings) {
            prettify(error, text, &cst.line_starts);
        }
        doc
    }

    /// A node of this document's schema. The keys of an object that are `undefined` are left out.
    pub fn create_node(&self, value: impl Into<Value>) -> Node {
        self.schema.create_node(value.into())
    }

    pub fn create_pair(&self, key: impl Into<Value>, value: impl Into<Value>) -> Pair {
        self.schema.create_pair(key.into(), value.into())
    }

    /// The node at `path`; the content itself for an empty path.
    pub fn get_in(&self, path: &[Key]) -> Option<Node> {
        if path.is_empty() {
            return (!self.contents.is_nullish()).then(|| self.contents.clone());
        }
        self.contents.get_below(path)
    }

    pub fn get(&self, key: impl Into<Key>) -> Option<Node> {
        self.get_in(&[key.into()])
    }

    pub fn has_in(&self, path: &[Key]) -> bool {
        let Some((last, parents)) = path.split_last() else {
            return true;
        };
        match self.get_in(parents) {
            Some(Node::Map(map)) => map.has(last),
            Some(Node::Seq(seq)) => seq.has(last),
            _ => false,
        }
    }

    pub fn has(&self, key: impl Into<Key>) -> bool {
        self.has_in(&[key.into()])
    }

    /// Set the value at `path`, making the collections that are missing on the way.
    pub fn set_in(&mut self, path: &[Key], value: impl Into<Node>) -> Result<(), Error> {
        if path.is_empty() {
            self.contents = value.into();
            return Ok(());
        }
        match &self.contents {
            Node::Map(map) => map.set_in(path, value),
            Node::Seq(seq) => seq.set_in(path, value),
            contents if contents.is_nullish() => {
                self.contents = self.schema.collection_from_path(path, value.into())?;
                Ok(())
            }
            _ => Err(no_collection()),
        }
    }

    pub fn set(&mut self, key: impl Into<Key>, value: impl Into<Node>) -> Result<(), Error> {
        self.set_in(&[key.into()], value)
    }

    /// Remove what is at `path`. `false` when nothing was there.
    pub fn delete_in(&mut self, path: &[Key]) -> Result<bool, Error> {
        if path.is_empty() {
            if self.contents.is_nullish() {
                return Ok(false);
            }
            self.contents = Node::NULL;
            return Ok(true);
        }
        match &self.contents {
            Node::Map(map) => map.delete_in(path),
            Node::Seq(seq) => seq.delete_in(path),
            _ => Err(no_collection()),
        }
    }

    pub fn delete(&mut self, key: impl Into<Key>) -> Result<bool, Error> {
        self.delete_in(&[key.into()])
    }

    /// The document as a JavaScript value.
    pub fn to_js(&self) -> Result<Value, Error> {
        to_js(self, &self.contents)
    }

    /// A part of the document as a JavaScript value: `node.toJS(document)`.
    pub fn node_to_js(&self, node: &Node) -> Result<Value, Error> {
        to_js(self, node)
    }

    /// The node an alias stands for: the last one before it with that anchor. `None` when there is none.
    pub fn resolve(&self, alias: &Alias) -> Option<Node> {
        let name = &alias.borrow().source;
        let (mut found, mut reached) = (None, false);
        visit(&self.contents, &mut |node| match node {
            Node::Alias(other) => reached = reached || other.is(alias),
            node if !reached && node.anchor().as_ref() == Some(name) => found = Some(node.clone()),
            _ => {}
        });
        found
    }

    /// The YAML text, which ends with a line break.
    pub fn write(&self) -> Result<String, Error> {
        self.write_with(WriteOptions::default())
    }

    pub fn write_with(&self, options: WriteOptions) -> Result<String, Error> {
        if !self.errors.is_empty() {
            return Err(Error::General("Document with errors cannot be stringified".to_owned()));
        }
        stringify_document(self, options)
    }
}
