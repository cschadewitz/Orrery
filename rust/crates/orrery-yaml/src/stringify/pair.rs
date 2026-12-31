//! `stringify/stringifyPair.js`

use super::comment::{indent_comment, line_comment, stringify_comment};
use super::{Ctx, Flags, INDENT_STEP};
use crate::error::Error;
use crate::nodes::{Node, Pair, ScalarType};
use orrery_js::string::len;

impl Ctx<'_> {
    pub(super) fn stringify_pair(&self, pair: &Pair, flags: &mut Flags) -> Result<String, Error> {
        let Pair { key, value, .. } = pair;
        let indent = &self.indent;
        let all_null_values = self.all_null_values;
        let in_flow = self.flows();
        let comment_of = |node: &Node| {
            node.meta()
                .and_then(|meta| meta.comment.clone())
                .filter(|comment| !comment.is_empty())
        };
        let mut key_comment = comment_of(key);
        let is_block = |style| matches!(style, Some(ScalarType::BlockFolded | ScalarType::BlockLiteral));
        let mut explicit_key = (key_comment.is_some() && value.is_nullish() && !in_flow)
            || match key {
                Node::Map(_) | Node::Seq(_) | Node::Alias(_) | Node::Pair(_) => true,
                Node::Scalar(scalar) => is_block(scalar.borrow().style),
                Node::Raw(value) => !value.is_truthy() || value.is_object_like(),
            };
        let mut ctx = Self {
            all_null_values: false,
            implicit_key: !explicit_key && !all_null_values,
            indent: format!("{indent}{INDENT_STEP}"),
            ..self.clone()
        };
        let mut key_flags = Flags::default();
        let mut text = ctx.stringify(key, &mut key_flags)?;
        if !explicit_key && !in_flow && len(&text) > 1024 {
            explicit_key = true;
        }
        if in_flow {
            if all_null_values || value.is_nullish() {
                flags.comment |= key_flags.comment;
                return Ok(if text.is_empty() {
                    "?".to_owned()
                } else if explicit_key {
                    format!("? {text}")
                } else {
                    text
                });
            }
        } else if all_null_values || (value.is_nullish() && explicit_key) {
            text = format!("? {text}");
            match key_comment.filter(|_| !key_flags.comment) {
                Some(comment) => text.push_str(&line_comment(&text, &ctx.indent, &stringify_comment(&comment))),
                None => flags.chomp_keep |= key_flags.chomp_keep,
            }
            return Ok(text);
        }
        if key_flags.comment {
            key_comment = None;
        }
        let key_line_comment = |text: &str| {
            key_comment
                .as_deref()
                .map(|c| line_comment(text, &ctx.indent, &stringify_comment(c)))
        };
        if explicit_key {
            if let Some(comment) = key_line_comment(&text) {
                text.push_str(&comment);
            }
            text = format!("? {text}\n{indent}:");
        } else {
            text.push(':');
            if let Some(comment) = key_line_comment(&text) {
                text.push_str(&comment);
            }
        }
        let created;
        let (mut space_before, mut comment_before, mut value_comment) = (false, None, None);
        let value = match value {
            Node::Raw(raw) if raw.is_object_like() => {
                created = self.doc.create_node(raw.clone());
                &created
            }
            value => {
                if let Some(meta) = value.meta() {
                    space_before = meta.space_before;
                    comment_before = meta.comment_before.clone().filter(|comment| !comment.is_empty());
                }
                value_comment = comment_of(value);
                value
            }
        };
        ctx.implicit_key = false;
        if !explicit_key && key_comment.is_none() && matches!(value, Node::Scalar(_)) {
            ctx.indent_at_start = Some(len(&text) + 1);
        }
        let mut value_flags = Flags::default();
        let value_text = ctx.stringify(value, &mut value_flags)?;
        let mut space = " ".to_owned();
        if key_comment.is_some() || space_before || comment_before.is_some() {
            space = if space_before { "\n" } else { "" }.to_owned();
            if let Some(comment) = &comment_before {
                space.push('\n');
                space.push_str(&indent_comment(&stringify_comment(comment), &ctx.indent));
            }
            if value_text.is_empty() && !in_flow {
                if space == "\n" && value_comment.is_some() {
                    space.push('\n');
                }
            } else {
                space.push('\n');
                space.push_str(&ctx.indent);
            }
        } else if !explicit_key && value.is_collection() {
            let (flow, is_empty) = match value {
                Node::Map(map) => (map.borrow().flow, map.borrow().items.is_empty()),
                Node::Seq(seq) => (seq.borrow().flow, seq.borrow().items.is_empty()),
                _ => (None, false),
            };
            let flow = ctx.in_flow.or(flow).unwrap_or(is_empty);
            let newline = value_text.find('\n');
            if (newline.is_some() || !flow) && !newline.is_some_and(|newline| has_props_line(&value_text, newline)) {
                space = format!("\n{}", ctx.indent);
            }
        } else if value_text.is_empty() || value_text.starts_with('\n') {
            space.clear();
        }
        text.push_str(&space);
        text.push_str(&value_text);
        if in_flow {
            flags.comment |= value_flags.comment;
        } else if let Some(comment) = value_comment.filter(|_| !value_flags.comment) {
            text.push_str(&line_comment(&text, &ctx.indent, &stringify_comment(&comment)));
        } else {
            flags.chomp_keep |= value_flags.chomp_keep;
        }
        Ok(text)
    }
}

/// Whether an anchor or tag has the first line of a collection's text for itself.
fn has_props_line(text: &str, newline: usize) -> bool {
    if !text.starts_with(['&', '!']) {
        return false;
    }
    let mut space = text.find(' ');
    if text.starts_with('&')
        && let Some(first) = space
        && first < newline
        && text[first + 1..].starts_with('!')
    {
        space = text[first + 1..].find(' ').map(|at| first + 1 + at);
    }
    space.is_none_or(|space| newline < space)
}
