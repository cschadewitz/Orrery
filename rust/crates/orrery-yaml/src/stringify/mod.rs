//! Writes a document as text (`stringify/`).

mod collection;
mod comment;
mod fold;
mod pair;
mod string;

use crate::directives::is_not_anchor_char;
use crate::document::{Document, WriteOptions};
use crate::error::{Error, with_stack};
use crate::nodes::{MapKind, Node, ScalarType};
use crate::schema::{ScalarView, Tag, TagKind};
use crate::value::Value;
use comment::{indent_comment, line_comment, stringify_comment};
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

const INDENT_STEP: &str = "  ";
const MIN_CONTENT_WIDTH: usize = 20;

/// The package passes one context down and copies it where a level changes it. A field that
/// `stringify` changes stays changed for the items that follow.
#[derive(Clone)]
struct Ctx<'a> {
    doc: &'a Document,
    /// The anchors written so far.
    anchors: Rc<RefCell<HashSet<String>>>,
    line_width: usize,
    all_null_values: bool,
    /// The text must be read as a string, so what looks like a number is quoted.
    actual_string: bool,
    force_block_indent: bool,
    implicit_key: bool,
    indent: String,
    indent_at_start: Option<usize>,
    in_flow: Option<bool>,
}

/// What `onComment` and `onChompKeep` report.
#[derive(Clone, Copy, Default)]
struct Flags {
    /// The node's comment is in the text already.
    comment: bool,
    /// The text ends with line breaks that belong to a block scalar.
    chomp_keep: bool,
}

impl<'a> Ctx<'a> {
    fn new(doc: &'a Document, line_width: usize) -> Self {
        Self {
            doc,
            anchors: Rc::default(),
            line_width,
            all_null_values: false,
            actual_string: false,
            force_block_indent: false,
            implicit_key: false,
            indent: String::new(),
            indent_at_start: None,
            in_flow: None,
        }
    }

    fn flows(&self) -> bool {
        self.in_flow == Some(true)
    }

    // needs to be called before value stringifier to allow for circular anchor refs
    fn stringify_props(&self, node: &Node, tag: &Tag) -> Result<String, Error> {
        let mut props = String::new();
        if let Some(anchor) = node.anchor() {
            check_anchor(&anchor)?;
            props = format!("&{anchor}");
            self.anchors.borrow_mut().insert(anchor);
        }
        let named = node.meta().and_then(|meta| meta.tag.clone());
        let tag = named.or_else(|| (!tag.is_default()).then(|| tag.kind.tag().to_owned()));
        if let Some(tag) = tag.filter(|tag| !tag.is_empty()) {
            if !props.is_empty() {
                props.push(' ');
            }
            props.push_str(&self.doc.directives.tag_string(&tag));
        }
        Ok(props)
    }

    fn stringify(&mut self, item: &Node, flags: &mut Flags) -> Result<String, Error> {
        let created;
        let mut tag = None;
        let node = match item {
            Node::Pair(pair) => return with_stack(|| self.stringify_pair(pair, flags)),
            Node::Alias(alias) => return self.stringify_alias(&alias.borrow().source),
            Node::Raw(value) => {
                (created, tag) = self.doc.schema.create_tagged_node(value.clone());
                &created
            }
            node => node,
        };
        let tag = match tag {
            Some(tag) => tag,
            None => self
                .doc
                .schema
                .tag_for_node(node)
                .map_err(|name| Error::General(format!("Tag not resolved for {name} value")))?,
        };
        let props = self.stringify_props(node, &tag)?;
        if !props.is_empty() {
            self.indent_at_start = Some(self.indent_at_start.unwrap_or(0) + orrery_js::string::len(&props) + 1);
        }
        let is_scalar = matches!(node, Node::Scalar(_));
        let text = match tag.kind {
            TagKind::Str => {
                let mut ctx = Self {
                    actual_string: true,
                    ..self.clone()
                };
                ctx.stringify_string(&ScalarView::of(node), flags)
            }
            TagKind::Binary => self.stringify_binary(ScalarView::of(node), flags),
            kind if kind.collection().is_none() => ScalarView::of(node).stringify(kind)?,
            _ if is_scalar => self.stringify_string(&ScalarView::of(node), flags),
            _ => with_stack(|| self.stringify_collection(node, flags))?,
        };
        if props.is_empty() {
            return Ok(text);
        }
        Ok(if is_scalar || text.starts_with(['{', '[']) {
            format!("{props} {text}")
        } else {
            format!("{props}\n{}{text}", self.indent)
        })
    }

    fn stringify_alias(&self, source: &str) -> Result<String, Error> {
        check_anchor(source)?;
        if !self.anchors.borrow().contains(source) {
            return Err(Error::General(format!(
                "Unresolved alias (the anchor must be set before the alias): {source}"
            )));
        }
        Ok(if self.implicit_key {
            format!("*{source} ")
        } else {
            format!("*{source}")
        })
    }

    /// `YAMLMap`'s, `YAMLSeq`'s and `YAMLSet`'s own `toString`.
    fn stringify_collection(&self, node: &Node, flags: &mut Flags) -> Result<String, Error> {
        let mut ctx = self.clone();
        match node {
            Node::Map(map) => {
                if map.borrow().kind == MapKind::Set {
                    if !map.has_all_null_values(true) {
                        return Err(Error::General("Set items must all have null values".to_owned()));
                    }
                    ctx.all_null_values = true;
                }
                if !ctx.all_null_values && map.has_all_null_values(false) {
                    ctx.all_null_values = true;
                }
                ctx.stringify_map(&map.borrow(), flags)
            }
            Node::Seq(seq) => ctx.stringify_seq(&seq.borrow(), flags),
            _ => Ok(String::new()),
        }
    }

    fn stringify_binary(&mut self, mut view: ScalarView, flags: &mut Flags) -> String {
        let Value::Bytes(bytes) = &view.value else {
            return String::new();
        };
        let mut text = orrery_js::buffer::to_base64(bytes);
        let style = *view.style.get_or_insert(ScalarType::BlockLiteral);
        if style != ScalarType::QuoteDouble {
            let line_width = self.line_width.saturating_sub(self.indent.len()).max(MIN_CONTENT_WIDTH);
            let lines: Vec<&str> = (0..text.len())
                .step_by(line_width)
                .map(|at| &text[at..(at + line_width).min(text.len())])
                .collect();
            text = lines.join(if style == ScalarType::BlockLiteral { "\n" } else { " " });
        }
        view.value = text.into();
        self.stringify_string(&view, flags)
    }
}

/// Verify that the input string is a valid anchor.
fn check_anchor(anchor: &str) -> Result<(), Error> {
    if anchor.contains(is_not_anchor_char) {
        let anchor = orrery_js::json::quote(anchor);
        return Err(Error::General(format!(
            "Anchor must not contain whitespace or control characters: {anchor}"
        )));
    }
    Ok(())
}

/// A collection that is the key of an object: its text on one line, if it can be.
pub(crate) fn stringify_key(
    doc: &Document,
    key: &Node,
    anchors: impl Iterator<Item = String>,
) -> Result<String, Error> {
    let mut ctx = Ctx::new(doc, WriteOptions::default().line_width);
    ctx.anchors.borrow_mut().extend(anchors);
    ctx.in_flow = Some(true);
    match key {
        Node::Alias(alias) => ctx.stringify_alias(&alias.borrow().source),
        key => ctx.stringify_collection(key, &mut Flags::default()),
    }
}

pub(crate) fn stringify_document(doc: &Document, options: WriteOptions) -> Result<String, Error> {
    let mut lines: Vec<String> = Vec::new();
    let directives = doc.directives.stringify(&doc.contents);
    let mut has_directives = doc.directives.doc_start;
    if !directives.is_empty() {
        lines.push(directives);
        has_directives = true;
    }
    if has_directives {
        lines.push("---".to_owned());
    }
    let text_of = |comment: &Option<String>| comment.clone().filter(|comment| !comment.is_empty());
    let mut ctx = Ctx::new(doc, options.line_width);
    if let Some(comment) = text_of(&doc.comment_before) {
        if lines.len() != 1 {
            lines.insert(0, String::new());
        }
        lines.insert(0, indent_comment(&stringify_comment(&comment), ""));
    }
    let doc_comment = text_of(&doc.comment);
    let mut chomp_keep = false;
    let mut content_comment = None;
    let is_truthy = match &doc.contents {
        Node::Raw(value) => value.is_truthy(),
        _ => true,
    };
    if is_truthy {
        if let Some(meta) = doc.contents.meta() {
            if meta.space_before && has_directives {
                lines.push(String::new());
            }
            if let Some(comment) = text_of(&meta.comment_before) {
                lines.push(indent_comment(&stringify_comment(&comment), ""));
            }
            // top-level block scalars need to be indented if followed by a comment
            ctx.force_block_indent = doc_comment.is_some();
            content_comment = text_of(&meta.comment);
        }
        let mut flags = Flags::default();
        let mut body = ctx.stringify(&doc.contents, &mut flags)?;
        chomp_keep = content_comment.is_none() && flags.chomp_keep;
        if flags.comment {
            content_comment = None;
        }
        if let Some(comment) = &content_comment {
            body.push_str(&line_comment(&body, "", &stringify_comment(comment)));
        }
        match lines.last_mut() {
            // Top-level block scalars with a preceding doc marker ought to use the
            // same line for their header.
            Some(last) if last == "---" && body.starts_with(['|', '>']) => *last = format!("--- {body}"),
            _ => lines.push(body),
        }
    } else {
        lines.push(ctx.stringify(&doc.contents, &mut Flags::default())?);
    }
    if doc.directives.doc_end {
        match doc_comment.map(|comment| stringify_comment(&comment)) {
            Some(comment) if comment.contains('\n') => {
                lines.push("...".to_owned());
                lines.push(indent_comment(&comment, ""));
            }
            Some(comment) => lines.push(format!("... {comment}")),
            None => lines.push("...".to_owned()),
        }
    } else if let Some(mut comment) = doc_comment {
        if chomp_keep {
            comment = comment.trim_start_matches('\n').to_owned();
        }
        if !comment.is_empty() {
            if (!chomp_keep || content_comment.is_some()) && lines.last().is_some_and(|last| !last.is_empty()) {
                lines.push(String::new());
            }
            lines.push(indent_comment(&stringify_comment(&comment), ""));
        }
    }
    Ok(lines.join("\n") + "\n")
}
