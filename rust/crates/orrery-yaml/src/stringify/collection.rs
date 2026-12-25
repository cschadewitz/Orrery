//! `stringify/stringifyCollection.js`

use super::comment::{indent_comment, line_comment, stringify_comment};
use super::{Ctx, Flags, INDENT_STEP};
use crate::error::Error;
use crate::nodes::{MapData, Meta, Node, Pair, SeqData};
use orrery_js::string::len;
use std::borrow::Cow;
use std::cell::Ref;

fn text_of(comment: &Option<String>) -> Option<&str> {
    comment.as_deref().filter(|comment| !comment.is_empty())
}

fn add_comment_before(indent: &str, lines: &mut Vec<String>, comment: Option<&str>, chomp_keep: bool) {
    let comment = comment.map(|comment| {
        if chomp_keep {
            comment.trim_start_matches('\n')
        } else {
            comment
        }
    });
    if let Some(comment) = comment.filter(|comment| !comment.is_empty()) {
        let comment = indent_comment(&stringify_comment(comment), indent);
        lines.push(orrery_js::string::trim_start(&comment).to_owned()); // Avoid double indent on first line
    }
}

/// The node whose comments go around an item: the item, or the key of a pair.
fn lead(item: &Node) -> Option<Ref<'_, Meta>> {
    match item {
        Node::Pair(pair) => pair.key.meta(),
        item => item.meta(),
    }
}

impl Ctx<'_> {
    pub(super) fn stringify_map(&self, map: &MapData, flags: &mut Flags) -> Result<String, Error> {
        let items = map
            .items
            .iter()
            .map(|pair: &Pair| Cow::Owned(Node::Pair(Box::new(pair.clone()))));
        if self.in_flow.or(map.flow) == Some(true) {
            self.stringify_flow(items, ['{', '}'], self.indent.clone())
        } else {
            self.stringify_block(items, &map.meta, "", "{}", &self.indent, flags)
        }
    }

    pub(super) fn stringify_seq(&self, seq: &SeqData, flags: &mut Flags) -> Result<String, Error> {
        let items = seq.items.iter().map(Cow::Borrowed);
        let item_indent = format!("{}  ", self.indent);
        if self.in_flow.or(seq.flow) == Some(true) {
            self.stringify_flow(items, ['[', ']'], item_indent)
        } else {
            self.stringify_block(items, &seq.meta, "- ", "[]", &item_indent, flags)
        }
    }

    fn stringify_block<'n>(
        &self,
        items: impl Iterator<Item = Cow<'n, Node>>,
        meta: &Meta,
        prefix: &str,
        empty: &str,
        item_indent: &str,
        flags: &mut Flags,
    ) -> Result<String, Error> {
        let mut ctx = Self {
            indent: item_indent.to_owned(),
            ..self.clone()
        };
        let mut chomp_keep = false; // flag for the preceding node's status
        let mut lines: Vec<String> = Vec::new();
        for item in items {
            let mut comment = None;
            if let Some(meta) = lead(&item) {
                if !chomp_keep && meta.space_before {
                    lines.push(String::new());
                }
                add_comment_before(&self.indent, &mut lines, text_of(&meta.comment_before), chomp_keep);
                if item.is_node() {
                    comment = text_of(&meta.comment).map(stringify_comment);
                }
            }
            let mut item_flags = Flags::default();
            let mut text = ctx.stringify(&item, &mut item_flags)?;
            chomp_keep = item_flags.chomp_keep;
            if let Some(comment) = comment.filter(|_| !item_flags.comment) {
                text.push_str(&line_comment(&text, item_indent, &comment));
                chomp_keep = false;
            }
            lines.push(format!("{prefix}{text}"));
        }
        let mut lines = lines.into_iter();
        let mut text = lines.next().unwrap_or_else(|| empty.to_owned());
        for line in lines {
            text.push('\n');
            if !line.is_empty() {
                text.push_str(&self.indent);
                text.push_str(&line);
            }
        }
        if let Some(comment) = text_of(&meta.comment) {
            text.push('\n');
            text.push_str(&indent_comment(&stringify_comment(comment), &self.indent));
            flags.comment = true;
        } else if chomp_keep {
            flags.chomp_keep = true;
        }
        Ok(text)
    }

    fn stringify_flow<'n>(
        &self,
        items: impl ExactSizeIterator<Item = Cow<'n, Node>>,
        [start, end]: [char; 2],
        item_indent: String,
    ) -> Result<String, Error> {
        let item_indent = item_indent + INDENT_STEP;
        let mut ctx = Self {
            indent: item_indent.clone(),
            in_flow: Some(true),
            ..self.clone()
        };
        let mut req_newline = false;
        let mut lines_at_value = 0;
        let mut lines: Vec<String> = Vec::new();
        let count = items.len();
        for (i, item) in items.enumerate() {
            let mut comment = None;
            if let Some(meta) = lead(&item) {
                if meta.space_before {
                    lines.push(String::new());
                }
                add_comment_before(&self.indent, &mut lines, text_of(&meta.comment_before), false);
                if item.is_node() {
                    comment = text_of(&meta.comment).map(str::to_owned);
                } else if text_of(&meta.comment).is_some() {
                    req_newline = true;
                }
            }
            if let Node::Pair(pair) = &*item {
                if let Some(value) = pair.value.meta() {
                    comment = text_of(&value.comment).map(str::to_owned);
                    if text_of(&value.comment_before).is_some() {
                        req_newline = true;
                    }
                } else if pair.value.is_nullish()
                    && let Some(key) = pair.key.meta()
                {
                    comment = text_of(&key.comment).map(str::to_owned);
                }
            }
            if comment.is_some() {
                req_newline = true;
            }
            let mut item_flags = Flags::default();
            let mut text = ctx.stringify(&item, &mut item_flags)?;
            req_newline = req_newline || lines.len() > lines_at_value || text.contains('\n');
            if i < count - 1 {
                text.push(',');
            }
            if let Some(comment) = comment.filter(|_| !item_flags.comment) {
                text.push_str(&line_comment(&text, &item_indent, &stringify_comment(&comment)));
            }
            lines.push(text);
            lines_at_value = lines.len();
        }
        if lines.is_empty() {
            return Ok(format!("{start}{end}"));
        }
        if !req_newline && self.line_width > 0 {
            req_newline = lines.iter().map(|line| len(line) + 2).sum::<usize>() + 2 > self.line_width;
        }
        if !req_newline {
            return Ok(format!("{start} {} {end}", lines.join(" ")));
        }
        let mut text = String::from(start);
        for line in lines {
            text.push('\n');
            if !line.is_empty() {
                text.push_str(INDENT_STEP);
                text.push_str(&self.indent);
                text.push_str(&line);
            }
        }
        Ok(format!("{text}\n{}{end}", self.indent))
    }
}
