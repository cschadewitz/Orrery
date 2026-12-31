//! Block maps and sequences, and the checks of `!!pairs`, `!!omap` and `!!set`
//! (`resolve-block-map.js`, `resolve-block-seq.js`).

use super::props::{Next, Where, contains_newline, resolve_props};
use super::{Ctx, add_comment, add_line, map_kind, node_error_pos, range_of, seq_kind, token_pos};
use crate::error::{ErrorCode, ErrorPos};
use crate::nodes::{MapData, MapKind, Node, Pair, Scalar, SeqData, SeqKind, YamlMap, YamlSeq};
use crate::parse::cst::{SourceToken, Token, TokenId, TokenType};
use crate::schema::{OMAP, SET, TagKind};
use crate::value::Value;

const START_COL: &str = "All mapping items must start at the same column";

impl Ctx<'_> {
    pub(super) fn new_map(&self, tag: Option<TagKind>, flow: Option<bool>) -> MapData {
        let kind = map_kind(tag);
        let mut map = MapData {
            flow,
            kind,
            schema: Some(self.schema.clone()),
            ..MapData::default()
        };
        if kind == MapKind::Set {
            map.meta.tag = Some(SET.to_owned());
        }
        map
    }

    pub(super) fn new_seq(&self, tag: Option<TagKind>, flow: Option<bool>) -> SeqData {
        let kind = seq_kind(tag);
        let mut seq = SeqData {
            flow,
            kind,
            ..SeqData::default()
        };
        if kind == SeqKind::OrderedMap {
            seq.meta.tag = Some(OMAP.to_owned());
        } else {
            seq.schema = Some(self.schema.clone());
        }
        seq
    }

    pub(super) fn resolve_block_map(&mut self, id: TokenId, tag: Option<TagKind>) -> Result<Node, String> {
        let cst = self.cst;
        let bm = &cst.tokens[id];
        let bm_indent = bm.indent().unwrap_or(0);
        let mut map = self.new_map(tag, None);
        self.at_root = false;
        let mut offset = bm.offset();
        let mut comment_end = None;
        for (index, item) in bm.items().iter().enumerate() {
            let key = self.token(item.key);
            let value = self.token(item.value);
            let sep = item.sep.as_deref();
            // key properties
            let key_props = resolve_props(
                self,
                &item.start,
                Where {
                    flow: None,
                    indicator: TokenType::ExplicitKeyInd,
                    next: key
                        .map(Next::from)
                        .or_else(|| sep.and_then(<[SourceToken]>::first).map(Next::from)),
                    offset,
                    parent_indent: bm_indent,
                    start_on_newline: true,
                },
            );
            let implicit_key = key_props.found.is_none();
            if let Some(found) = key_props.found {
                if found.indent != bm_indent {
                    self.error(ErrorPos::at(offset), ErrorCode::BadIndent, START_COL);
                }
            } else {
                if let Some(key) = key {
                    if matches!(key, Token::BlockSeq { .. }) {
                        self.error(
                            ErrorPos::at(offset),
                            ErrorCode::BlockAsImplicitKey,
                            "A block sequence may not be used as an implicit map key",
                        );
                    } else if key.indent().is_some_and(|indent| indent != bm_indent) {
                        self.error(ErrorPos::at(offset), ErrorCode::BadIndent, START_COL);
                    }
                }
                if key_props.anchor.is_none() && key_props.tag.is_none() && sep.is_none() {
                    comment_end = Some(key_props.end);
                    if !key_props.comment.is_empty() {
                        add_line(&mut map.meta.comment, &key_props.comment);
                    }
                    continue;
                }
                if key_props.newline_after_prop.is_some() || contains_newline(self, key) {
                    let pos = match (key, item.start.last()) {
                        (Some(key), _) => token_pos(self.cst, key),
                        (None, Some(last)) => last.pos(),
                        (None, None) => ErrorPos::at(offset),
                    };
                    self.error(
                        pos,
                        ErrorCode::MultilineImplicitKey,
                        "Implicit keys need to be on a single line",
                    );
                }
            }
            // key value
            self.at_key = true;
            let key_start = key_props.end;
            let key_node = match item.key {
                Some(key) => self.compose_node(key, &key_props),
                None => self.compose_empty_node(key_start, Some(&item.start), &key_props),
            };
            self.at_key = false;
            if Self::map_includes(&map.items, &key_node) {
                self.error(
                    ErrorPos::at(key_start),
                    ErrorCode::DuplicateKey,
                    "Map keys must be unique",
                );
            }
            // value properties
            let value_props = resolve_props(
                self,
                sep.unwrap_or(&[]),
                Where {
                    flow: None,
                    indicator: TokenType::MapValueInd,
                    next: value.map(Next::from),
                    offset: range_of(&key_node)[2],
                    parent_indent: bm_indent,
                    start_on_newline: key.is_none_or(|key| matches!(key, Token::BlockScalar { .. })),
                },
            );
            offset = value_props.end;
            let src_token = self.src_item(id, index);
            if let Some(found) = value_props.found {
                if implicit_key {
                    if matches!(value, Some(Token::BlockMap { .. })) && !value_props.has_newline {
                        self.error(
                            ErrorPos::at(offset),
                            ErrorCode::BlockAsImplicitKey,
                            "Nested mappings are not allowed in compact mappings",
                        );
                    }
                    if self.is_over_1024(key_props.start, found.offset) {
                        self.error(
                            node_error_pos(&key_node),
                            ErrorCode::KeyOver1024Chars,
                            "The : indicator must be at most 1024 chars after the start of an implicit block mapping key",
                        );
                    }
                }
                // value value
                let value_node = match item.value {
                    Some(value) => self.compose_node(value, &value_props),
                    None => self.compose_empty_node(offset, sep, &value_props),
                };
                offset = range_of(&value_node)[2];
                map.items.push(Pair {
                    key: key_node,
                    value: value_node,
                    src_token,
                });
            } else {
                // key with no value
                if implicit_key {
                    self.error(
                        node_error_pos(&key_node),
                        ErrorCode::MissingChar,
                        "Implicit map keys need to be followed by map values",
                    );
                }
                if !value_props.comment.is_empty() {
                    add_comment(&key_node, &value_props.comment);
                }
                map.items.push(Pair {
                    key: key_node,
                    value: Node::NULL,
                    src_token,
                });
            }
        }
        if let Some(end) = comment_end.filter(|end| *end > 0 && *end < offset) {
            self.error(
                ErrorPos::at(end),
                ErrorCode::Impossible,
                "Map comment with trailing content",
            );
        }
        map.meta.range = Some([bm.offset(), offset, comment_end.unwrap_or(offset)]);
        Ok(YamlMap::new(map).into())
    }

    /// `start < indicator - 1024`, counted in UTF-16 units.
    pub(super) fn is_over_1024(&self, start: usize, indicator: usize) -> bool {
        indicator > start + 1024
            && self
                .cst
                .text
                .get(start..indicator)
                .is_some_and(|key| orrery_js::string::len(key) > 1024)
    }

    pub(super) fn resolve_block_seq(&mut self, id: TokenId, tag: Option<TagKind>) -> Result<Node, String> {
        let bs = &self.cst.tokens[id];
        let mut seq = self.new_seq(tag, None);
        self.at_root = false;
        self.at_key = false;
        let mut offset = bs.offset();
        let mut comment_end = None;
        for item in bs.items() {
            let value = self.token(item.value);
            let props = resolve_props(
                self,
                &item.start,
                Where {
                    flow: None,
                    indicator: TokenType::SeqItemInd,
                    next: value.map(Next::from),
                    offset,
                    parent_indent: bs.indent().unwrap_or(0),
                    start_on_newline: true,
                },
            );
            if props.found.is_none() {
                if props.anchor.is_none() && props.tag.is_none() && value.is_none() {
                    comment_end = Some(props.end);
                    if !props.comment.is_empty() {
                        seq.meta.comment = Some(props.comment);
                    }
                    continue;
                }
                if matches!(value, Some(Token::BlockSeq { .. })) {
                    self.error(
                        ErrorPos::at(props.end),
                        ErrorCode::BadIndent,
                        "All sequence items must start at the same column",
                    );
                } else {
                    self.error(
                        ErrorPos::at(offset),
                        ErrorCode::MissingChar,
                        "Sequence item without - indicator",
                    );
                }
            }
            let node = match item.value {
                Some(value) => self.compose_node(value, &props),
                None => self.compose_empty_node(props.end, Some(&item.start), &props),
            };
            offset = range_of(&node)[2];
            seq.items.push(node);
        }
        seq.meta.range = Some([bs.offset(), offset, comment_end.unwrap_or(offset)]);
        Ok(YamlSeq::new(seq).into())
    }
}

fn prepend_line(slot: &mut Option<String>, text: &str) {
    *slot = Some(match slot.as_deref() {
        Some(old) if !old.is_empty() => format!("{text}\n{old}"),
        _ => text.to_owned(),
    });
}

/// Each item of a `!!pairs` or `!!omap` sequence becomes a pair.
fn resolve_pairs(seq: &YamlSeq, errors: &mut Vec<String>) {
    let mut seq = seq.borrow_mut();
    for item in &mut seq.items {
        let pair = match item {
            Node::Pair(_) => continue,
            Node::Map(map) => {
                let map = map.borrow();
                if map.items.len() > 1 {
                    errors.push("Each pair must have its own sequence indicator".to_owned());
                }
                let pair = map
                    .items
                    .first()
                    .cloned()
                    .unwrap_or_else(|| Pair::new(Scalar::new(Default::default()), Node::NULL));
                if let Some(before) = map.meta.comment_before.as_deref().filter(|text| !text.is_empty())
                    && let Some(mut key) = pair.key.meta_mut()
                {
                    prepend_line(&mut key.comment_before, before);
                }
                if let Some(comment) = map.meta.comment.as_deref().filter(|text| !text.is_empty()) {
                    let node = if pair.value.is_nullish() {
                        &pair.key
                    } else {
                        &pair.value
                    };
                    if let Some(mut meta) = node.meta_mut() {
                        prepend_line(&mut meta.comment, comment);
                    }
                }
                pair
            }
            Node::Scalar(_) | Node::Seq(_) | Node::Alias(_) | Node::Raw(_) => Pair::new(item.clone(), Node::NULL),
        };
        *item = Node::Pair(Box::new(pair));
    }
}

/// `tag.resolve` of the collection tags. Gives the messages of what is wrong.
pub(super) fn resolve_tag(node: &Node, kind: TagKind) -> Vec<String> {
    let mut errors = Vec::new();
    match (kind, node) {
        (TagKind::Pairs, Node::Seq(seq)) => resolve_pairs(seq, &mut errors),
        (TagKind::Omap, Node::Seq(seq)) => {
            resolve_pairs(seq, &mut errors);
            let mut seen: Vec<Value> = Vec::new();
            for item in &seq.borrow().items {
                let Node::Pair(pair) = item else { continue };
                let Node::Scalar(key) = &pair.key else { continue };
                let key = &key.borrow().value;
                if seen.iter().any(|other| other.same_value_zero(key)) {
                    errors.push(format!(
                        "Ordered maps must not include duplicate keys: {}",
                        key.to_js_string()
                    ));
                } else {
                    seen.push(key.clone());
                }
            }
        }
        (TagKind::Set, Node::Map(map)) => {
            if map.has_all_null_values(true) {
                // The package makes a new set here and does not give it the schema.
                map.borrow_mut().schema = None;
            } else {
                errors.push("Set items must all have null values".to_owned());
            }
        }
        _ => {}
    }
    errors
}
