//! `{ }` and `[ ]` (`resolve-flow-collection.js`).

use super::props::{Next, Where, contains_newline, resolve_end, resolve_props};
use super::{Ctx, add_comment, add_line, is_block, node_error_pos, range_of, token_pos};
use crate::error::{ErrorCode, ErrorPos};
use crate::nodes::{MapData, Node, Pair, SeqData, YamlMap, YamlSeq};
use crate::parse::cst::{SourceToken, Token, TokenId, TokenType};
use crate::schema::TagKind;

const BLOCK: &str = "Block collections are not allowed within flow collections";
const SINGLE_LINE: &str = "Implicit keys of flow sequence pairs need to be on a single line";

enum Coll {
    Map(MapData),
    Seq(SeqData),
}

impl Coll {
    fn comment(&mut self) -> &mut Option<String> {
        match self {
            Self::Map(map) => &mut map.meta.comment,
            Self::Seq(seq) => &mut seq.meta.comment,
        }
    }
}

/// The comment on the line of the comma, which belongs to the item before it.
fn previous_item_comment<'a>(ctx: &Ctx<'a>, start: &[SourceToken]) -> &'a str {
    start
        .iter()
        .find(|token| !matches!(token.kind, TokenType::Comma | TokenType::Space))
        .filter(|token| token.kind == TokenType::Comment)
        .map_or("", |token| &token.source(&ctx.cst.text)[1..])
}

impl Ctx<'_> {
    pub(super) fn resolve_flow_collection(&mut self, id: TokenId, tag: Option<TagKind>) -> Result<Node, String> {
        let cst = self.cst;
        let Token::FlowCollection {
            offset: fc_offset,
            indent,
            start: fc_start,
            items,
            end: fc_end,
        } = &cst.tokens[id]
        else {
            return Err("Expected a flow collection".to_owned());
        };
        let (fc_offset, indent) = (*fc_offset, *indent);
        let is_map = fc_start.kind == TokenType::FlowMapStart;
        let name = if is_map { "flow map" } else { "flow sequence" };
        let mut coll = if is_map {
            Coll::Map(self.new_map(tag, Some(true)))
        } else {
            Coll::Seq(self.new_seq(tag, Some(true)))
        };
        let at_root = self.at_root;
        self.at_root = false;
        self.at_key = false;
        let mut offset = fc_offset + fc_start.len;
        for (i, item) in items.iter().enumerate() {
            let key = self.token(item.key);
            let value = self.token(item.value);
            let sep = item.sep.as_deref();
            let mut props = resolve_props(
                self,
                &item.start,
                Where {
                    flow: Some(name),
                    indicator: TokenType::ExplicitKeyInd,
                    next: key
                        .map(Next::from)
                        .or_else(|| sep.and_then(<[SourceToken]>::first).map(Next::from)),
                    offset,
                    parent_indent: indent,
                    start_on_newline: false,
                },
            );
            if props.found.is_none() {
                if props.anchor.is_none() && props.tag.is_none() && sep.is_none() && value.is_none() {
                    if let (0, Some(comma)) = (i, props.comma) {
                        self.error(
                            comma.pos(),
                            ErrorCode::UnexpectedToken,
                            format!("Unexpected , in {name}"),
                        );
                    } else if i < items.len() - 1 {
                        self.error(
                            ErrorPos::at(props.start),
                            ErrorCode::UnexpectedToken,
                            format!("Unexpected empty item in {name}"),
                        );
                    }
                    if !props.comment.is_empty() {
                        add_line(coll.comment(), &props.comment);
                    }
                    offset = props.end;
                    continue;
                }
                if !is_map
                    && let Some(key) = key
                    && contains_newline(self, Some(key))
                {
                    self.error(token_pos(self.cst, key), ErrorCode::MultilineImplicitKey, SINGLE_LINE);
                }
            }
            if i == 0 {
                if let Some(comma) = props.comma {
                    self.error(
                        comma.pos(),
                        ErrorCode::UnexpectedToken,
                        format!("Unexpected , in {name}"),
                    );
                }
            } else {
                if props.comma.is_none() {
                    self.error(
                        ErrorPos::at(props.start),
                        ErrorCode::MissingChar,
                        format!("Missing , between {name} items"),
                    );
                }
                let previous_comment = previous_item_comment(self, &item.start);
                if !props.comment.is_empty() && !previous_comment.is_empty() {
                    let previous = match &coll {
                        Coll::Map(map) => map.items.last().map(|pair| {
                            if pair.value.is_nullish() {
                                &pair.key
                            } else {
                                &pair.value
                            }
                        }),
                        Coll::Seq(seq) => seq.items.last(),
                    };
                    // The package reads the comment of an item that is not there, and reports what that throws.
                    let previous =
                        previous.ok_or_else(|| "Cannot read properties of undefined (reading 'comment')".to_owned())?;
                    add_comment(previous, previous_comment);
                    props.comment = props.comment.get(previous_comment.len() + 1..).unwrap_or("").to_owned();
                }
            }
            if !is_map && sep.is_none() && props.found.is_none() {
                // item is a value in a seq
                // → key & sep are empty, start does not include ? or :
                let value_node = match item.value {
                    Some(value) => self.compose_node(value, &props),
                    None => self.compose_empty_node(props.end, None, &props),
                };
                offset = range_of(&value_node)[2];
                if is_block(value) {
                    self.error(node_error_pos(&value_node), ErrorCode::BlockInFlow, BLOCK);
                }
                if let Coll::Seq(seq) = &mut coll {
                    seq.items.push(value_node);
                }
                continue;
            }
            // item is a key+value pair
            // key value
            self.at_key = true;
            let key_start = props.end;
            let key_node = match item.key {
                Some(key) => self.compose_node(key, &props),
                None => self.compose_empty_node(key_start, Some(&item.start), &props),
            };
            if is_block(key) {
                self.error(node_error_pos(&key_node), ErrorCode::BlockInFlow, BLOCK);
            }
            self.at_key = false;
            // value properties
            let value_props = resolve_props(
                self,
                sep.unwrap_or(&[]),
                Where {
                    flow: Some(name),
                    indicator: TokenType::MapValueInd,
                    next: value.map(Next::from),
                    offset: range_of(&key_node)[2],
                    parent_indent: indent,
                    start_on_newline: false,
                },
            );
            if let Some(found) = value_props.found {
                if !is_map && props.found.is_none() {
                    let newline = sep
                        .unwrap_or(&[])
                        .iter()
                        .take_while(|token| **token != found)
                        .find(|token| token.kind == TokenType::Newline);
                    if let Some(newline) = newline {
                        self.error(newline.pos(), ErrorCode::MultilineImplicitKey, SINGLE_LINE);
                    }
                    if self.is_over_1024(props.start, found.offset) {
                        self.error(
                            found.pos(),
                            ErrorCode::KeyOver1024Chars,
                            "The : indicator must be at most 1024 chars after the start of an implicit flow sequence key",
                        );
                    }
                }
            } else if let Some(value) = value {
                let starts_with_colon = value
                    .source_len()
                    .is_some_and(|len| crate::parse::cst::slice(&cst.text, value.offset(), len).starts_with(':'));
                if starts_with_colon {
                    self.error(
                        token_pos(self.cst, value),
                        ErrorCode::MissingChar,
                        format!("Missing space after : in {name}"),
                    );
                } else {
                    self.error(
                        ErrorPos::at(value_props.start),
                        ErrorCode::MissingChar,
                        format!("Missing , or : between {name} items"),
                    );
                }
            }
            // value value
            let value_node = match item.value {
                Some(value) => Some(self.compose_node(value, &value_props)),
                None if value_props.found.is_some() => {
                    Some(self.compose_empty_node(value_props.end, sep, &value_props))
                }
                None => None,
            };
            if let Some(value_node) = &value_node {
                if is_block(value) {
                    self.error(node_error_pos(value_node), ErrorCode::BlockInFlow, BLOCK);
                }
            } else if !value_props.comment.is_empty() {
                add_comment(&key_node, &value_props.comment);
            }
            offset = value_node.as_ref().map_or(value_props.end, |node| range_of(node)[2]);
            let pair_range = {
                let [_, value_end, node_end] = range_of(value_node.as_ref().unwrap_or(&key_node));
                [range_of(&key_node)[0], value_end, node_end]
            };
            let pair = Pair {
                key: key_node,
                value: value_node.unwrap_or(Node::NULL),
                src_token: self.src_item(id, i),
            };
            match &mut coll {
                Coll::Map(map) => {
                    if Self::map_includes(&map.items, &pair.key) {
                        self.error(
                            ErrorPos::at(key_start),
                            ErrorCode::DuplicateKey,
                            "Map keys must be unique",
                        );
                    }
                    map.items.push(pair);
                }
                Coll::Seq(seq) => {
                    let mut map = self.new_map(None, Some(true));
                    map.items.push(pair);
                    map.meta.range = Some(pair_range);
                    seq.items.push(YamlMap::new(map).into());
                }
            }
        }
        let (expected, expected_kind) = if is_map {
            ("}", TokenType::FlowMapEnd)
        } else {
            ("]", TokenType::FlowSeqEnd)
        };
        let mut after = fc_end.as_slice();
        let mut close = offset;
        match fc_end.first() {
            Some(end) if end.kind == expected_kind => {
                close = end.end();
                after = &fc_end[1..];
            }
            end => {
                let name = if is_map { "Flow map" } else { "Flow sequence" };
                let (code, message) = if at_root {
                    (ErrorCode::MissingChar, format!("{name} must end with a {expected}"))
                } else {
                    (
                        ErrorCode::BadIndent,
                        format!("{name} in block collection must be sufficiently indented and end with a {expected}"),
                    )
                };
                self.error(ErrorPos::at(offset), code, message);
                if end.is_some_and(|end| orrery_js::string::len(end.source(&cst.text)) == 1) {
                    after = &fc_end[1..];
                }
            }
        }
        let mut end_offset = close;
        if !after.is_empty() {
            let (comment, end) = resolve_end(self, after, close, true);
            if let Some(comment) = comment {
                add_line(coll.comment(), &comment);
            }
            end_offset = end;
        }
        let range = Some([fc_offset, close, end_offset]);
        Ok(match coll {
            Coll::Map(mut map) => {
                map.meta.range = range;
                YamlMap::new(map).into()
            }
            Coll::Seq(mut seq) => {
                seq.meta.range = range;
                YamlSeq::new(seq).into()
            }
        })
    }
}
