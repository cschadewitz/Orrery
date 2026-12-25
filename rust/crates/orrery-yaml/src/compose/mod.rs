//! Builds the document tree from the concrete syntax tree (`compose/`).

mod block;
mod composer;
mod flow;
mod props;
mod scalar;

pub(crate) use composer::compose_first;

use crate::directives::Directives;
use crate::error::{ErrorCode, ErrorPos, MAX_DEPTH, ParseError, TOO_DEEP, with_stack};
use crate::nodes::{Alias, AliasData, MapKind, Node, Scalar, ScalarData, SeqKind};
use crate::parse::cst::{Cst, SourceToken, SrcItem, SrcToken, Token, TokenId, TokenType, slice};
use crate::schema::{Collection, SchemaRef, TagKind};
use props::{Props, advance, resolve_end};
use std::rc::Rc;

/// The state of composing one document.
struct Ctx<'a> {
    cst: &'a Rc<Cst>,
    directives: &'a Directives,
    schema: SchemaRef,
    keep_source_tokens: bool,
    at_key: bool,
    at_root: bool,
    depth: usize,
    errors: &'a mut Vec<ParseError>,
    warnings: &'a mut Vec<ParseError>,
}

fn problem(pos: ErrorPos, code: ErrorCode, message: impl Into<String>) -> ParseError {
    ParseError {
        code,
        message: message.into(),
        pos,
        line_pos: None,
    }
}

impl SourceToken {
    fn pos(&self) -> ErrorPos {
        match self.kind {
            // Its source is a mark of the lexer's own that is not in the text.
            TokenType::FlowErrorEnd => ErrorPos::at(self.offset),
            _ => ErrorPos::range(self.offset, self.end()),
        }
    }
}

fn token_pos(cst: &Cst, token: &Token) -> ErrorPos {
    match token {
        Token::Error { source, .. } => return source.pos(),
        // The text of a block scalar comes after its header, and still counts from the start of it.
        Token::BlockScalar {
            offset,
            source: (at, len),
            ..
        } => {
            let units = orrery_js::string::len(slice(&cst.text, *at, *len));
            return ErrorPos::range(*offset, advance(&cst.text, *offset, units));
        }
        _ => {}
    }
    match token.source_len() {
        Some(len) => ErrorPos::range(token.offset(), token.offset() + len),
        None => ErrorPos::at(token.offset()),
    }
}

fn is_block(token: Option<&Token>) -> bool {
    token.is_some_and(Token::is_block_collection)
}

fn add_line(comment: &mut Option<String>, text: &str) {
    match comment {
        Some(comment) if !comment.is_empty() => {
            comment.push('\n');
            comment.push_str(text);
        }
        _ => *comment = Some(text.to_owned()),
    }
}

/// `node.range`. Every composed node has one.
fn range_of(node: &Node) -> [usize; 3] {
    node.range().unwrap_or_default()
}

fn node_error_pos(node: &Node) -> ErrorPos {
    let [start, end, _] = range_of(node);
    ErrorPos::range(start, end)
}

/// `node.comment = comment`, on a line of its own after one that is there.
fn add_comment(node: &Node, text: &str) {
    if let Some(mut meta) = node.meta_mut() {
        add_line(&mut meta.comment, text);
    }
}

impl<'a> Ctx<'a> {
    fn error(&mut self, pos: ErrorPos, code: ErrorCode, message: impl Into<String>) {
        self.errors.push(problem(pos, code, message));
    }

    fn warn(&mut self, pos: ErrorPos, code: ErrorCode, message: impl Into<String>) {
        self.warnings.push(problem(pos, code, message));
    }

    fn token(&self, id: Option<TokenId>) -> Option<&'a Token> {
        id.map(|id| &self.cst.tokens[id])
    }

    fn src_item(&self, collection: TokenId, index: usize) -> Option<SrcItem> {
        self.keep_source_tokens.then(|| SrcItem {
            collection: SrcToken {
                cst: self.cst.clone(),
                id: collection,
            },
            index,
        })
    }

    fn compose_node(&mut self, id: TokenId, props: &Props) -> Node {
        let token = &self.cst.tokens[id];
        let mut is_src_token = true;
        let anchor = props.anchor.map(|anchor| anchor.source(&self.cst.text)[1..].to_owned());
        let set_anchor = |node: &Node| {
            if let (Some(mut meta), Some(anchor)) = (node.meta_mut(), &anchor) {
                meta.anchor = Some(anchor.clone());
            }
        };
        let mut node = None;
        match token {
            Token::FlowScalar { source, .. } if source.kind == TokenType::Alias => {
                node = Some(self.compose_alias(token));
                if props.anchor.is_some() || props.tag.is_some() {
                    self.error(
                        token_pos(self.cst, token),
                        ErrorCode::AliasProps,
                        "An alias node must not specify any properties",
                    );
                }
            }
            Token::FlowScalar { .. } | Token::BlockScalar { .. } => {
                let scalar = self.compose_scalar(token, props.tag.as_ref());
                set_anchor(&scalar);
                node = Some(scalar);
            }
            Token::BlockMap { .. } | Token::BlockSeq { .. } | Token::FlowCollection { .. } => {
                match self.compose_collection(id, props) {
                    Ok(collection) => {
                        set_anchor(&collection);
                        node = Some(collection);
                    }
                    // Almost certainly here due to a stack overflow
                    Err(message) => self.error(token_pos(self.cst, token), ErrorCode::ResourceExhaustion, message),
                }
            }
            _ => {
                let message = match token {
                    Token::Error { message, .. } => message.clone(),
                    token => format!("Unsupported token (type: {})", token.kind().as_str()),
                };
                self.error(token_pos(self.cst, token), ErrorCode::UnexpectedToken, message);
                is_src_token = false;
            }
        }
        let node = node.unwrap_or_else(|| self.compose_empty_node(token.offset(), None, props));
        if let Some(token) = props.anchor
            && node.meta().is_some_and(|meta| meta.anchor.as_deref() == Some(""))
        {
            self.error(token.pos(), ErrorCode::BadAlias, "Anchor cannot be an empty string");
        }
        if let Some(mut meta) = node.meta_mut() {
            if props.space_before {
                meta.space_before = true;
            }
            if !props.comment.is_empty() {
                let comment = Some(props.comment.clone());
                if matches!(token, Token::FlowScalar { source, .. } if source.kind == TokenType::Scalar && source.len == 0)
                {
                    meta.comment = comment;
                } else {
                    meta.comment_before = comment;
                }
            }
            if self.keep_source_tokens && is_src_token {
                meta.src_token = Some(SrcToken {
                    cst: self.cst.clone(),
                    id,
                });
            }
        }
        node
    }

    fn compose_empty_node(&mut self, offset: usize, before: Option<&[SourceToken]>, props: &Props) -> Node {
        let offset = props::empty_scalar_position(offset, before);
        let token = Token::FlowScalar {
            source: SourceToken {
                kind: TokenType::Scalar,
                offset,
                indent: 0,
                len: 0,
            },
            end: None,
        };
        let node = self.compose_scalar(&token, props.tag.as_ref());
        if let Some(anchor) = props.anchor {
            let name = &anchor.source(&self.cst.text)[1..];
            if let Some(mut meta) = node.meta_mut() {
                meta.anchor = Some(name.to_owned());
            }
            if name.is_empty() {
                self.error(anchor.pos(), ErrorCode::BadAlias, "Anchor cannot be an empty string");
            }
        }
        if let Some(mut meta) = node.meta_mut() {
            if props.space_before {
                meta.space_before = true;
            }
            if !props.comment.is_empty() {
                meta.comment = Some(props.comment.clone());
                if let Some(range) = &mut meta.range {
                    range[2] = props.end;
                }
            }
        }
        node
    }

    fn compose_alias(&mut self, token: &Token) -> Node {
        let Token::FlowScalar { source, end } = token else {
            return Node::NULL;
        };
        let name = &source.source(&self.cst.text)[1..];
        if name.is_empty() {
            self.error(
                ErrorPos::at(source.offset),
                ErrorCode::BadAlias,
                "Alias cannot be an empty string",
            );
        }
        if name.ends_with(':') {
            self.warn(
                ErrorPos::at(source.end() - 1),
                ErrorCode::BadAlias,
                "Alias ending in : is ambiguous",
            );
        }
        let (comment, offset) = resolve_end(self, end.as_deref().unwrap_or(&[]), source.end(), true);
        let mut alias = AliasData {
            source: name.to_owned(),
            ..AliasData::default()
        };
        alias.meta.range = Some([source.offset, source.end(), offset]);
        alias.meta.comment = comment;
        Alias::new(alias).into()
    }

    fn resolve_collection(
        &mut self,
        id: TokenId,
        tag_name: Option<&str>,
        tag: Option<TagKind>,
    ) -> Result<Node, String> {
        if self.depth >= MAX_DEPTH {
            return Err(TOO_DEEP.to_owned());
        }
        self.depth += 1;
        let coll = with_stack(|| match &self.cst.tokens[id] {
            Token::BlockMap { .. } => self.resolve_block_map(id, tag),
            Token::BlockSeq { .. } => self.resolve_block_seq(id, tag),
            _ => self.resolve_flow_collection(id, tag),
        });
        self.depth -= 1;
        let coll = coll?;
        // If the tag name is '!', then use the tagName from the node class used to create it.
        let name = match tag_name {
            Some("!") => Some(if coll.as_map().is_some() {
                TagKind::Map.tag()
            } else {
                TagKind::Seq.tag()
            }),
            name => name,
        };
        if let (Some(name), Some(mut meta)) = (name, coll.meta_mut()) {
            meta.tag = Some(name.to_owned());
        }
        Ok(coll)
    }

    fn compose_collection(&mut self, id: TokenId, props: &Props) -> Result<Node, String> {
        let token = &self.cst.tokens[id];
        let tag_name = props.tag.and_then(|tag| self.tag_name(&tag));
        if matches!(token, Token::BlockSeq { .. }) {
            let last_prop = match (props.anchor, props.tag) {
                (Some(anchor), Some(tag)) => Some(if anchor.offset > tag.offset { anchor } else { tag }),
                (anchor, tag) => anchor.or(tag),
            };
            if let Some(last_prop) = last_prop
                && props
                    .newline_after_prop
                    .is_none_or(|newline| newline.offset < last_prop.offset)
            {
                self.error(
                    last_prop.pos(),
                    ErrorCode::MissingChar,
                    "Missing newline after block sequence props",
                );
            }
        }
        let expected = match token {
            Token::BlockMap { .. } => Collection::Map,
            Token::FlowCollection { start, .. } if start.kind == TokenType::FlowMapStart => Collection::Map,
            _ => Collection::Seq,
        };
        let generic = match expected {
            Collection::Map => TagKind::Map.tag(),
            Collection::Seq => TagKind::Seq.tag(),
        };
        // shortcut: check if it's a generic YAMLMap or YAMLSeq
        // before jumping into the custom tag logic.
        let (Some(tag_token), Some(name)) = (props.tag, tag_name.as_deref().filter(|name| !name.is_empty())) else {
            return self.resolve_collection(id, None, None);
        };
        if name == "!" || name == generic {
            return self.resolve_collection(id, Some(name), None);
        }
        let kind = match self.schema.collection_tag(name, expected) {
            Ok(kind) => kind,
            Err(known) => {
                match known {
                    Some(kind) => self.warn(
                        tag_token.pos(),
                        ErrorCode::BadCollectionType,
                        format!(
                            "{name} used for {} collection, but expects {}",
                            expected.as_str(),
                            kind.collection().map_or("scalar", Collection::as_str)
                        ),
                    ),
                    None => {
                        self.warn(
                            tag_token.pos(),
                            ErrorCode::TagResolveFailed,
                            format!("Unresolved tag: {name}"),
                        );
                    }
                }
                return self.resolve_collection(id, Some(name), None);
            }
        };
        let node = self.resolve_collection(id, Some(name), Some(kind))?;
        for message in block::resolve_tag(&node, kind) {
            self.error(tag_token.pos(), ErrorCode::TagResolveFailed, message);
        }
        if let Some(mut meta) = node.meta_mut() {
            meta.tag = Some(name.to_owned());
        }
        Ok(node)
    }

    /// The full name of a tag; its problems are errors.
    fn tag_name(&mut self, tag: &SourceToken) -> Option<String> {
        let errors = &mut *self.errors;
        self.directives.tag_name(tag.source(&self.cst.text), |message| {
            errors.push(problem(tag.pos(), ErrorCode::TagResolveFailed, message));
        })
    }

    fn compose_scalar(&mut self, token: &Token, tag_token: Option<&SourceToken>) -> Node {
        let text = match token {
            Token::BlockScalar { .. } => self.resolve_block_scalar(token),
            _ => self.resolve_flow_scalar(token),
        };
        let pos = tag_token.map_or_else(|| token_pos(self.cst, token), SourceToken::pos);
        let tag_name = tag_token
            .and_then(|tag| self.tag_name(tag))
            .filter(|name| !name.is_empty());
        let kind = match (&tag_name, token) {
            (Some(name), _) if name == "!" => TagKind::Str, // non-specific tag
            (Some(name), _) => self.schema.scalar_tag(name, &text.value).unwrap_or_else(|| {
                let message = format!("Unresolved tag: {name}");
                if name == TagKind::Str.tag() {
                    self.error(pos, ErrorCode::TagResolveFailed, message);
                } else {
                    self.warn(pos, ErrorCode::TagResolveFailed, message);
                }
                TagKind::Str
            }),
            (None, Token::FlowScalar { source, .. }) if source.kind == TokenType::Scalar => {
                self.schema.plain_tag(&text.value, self.at_key)
            }
            _ => TagKind::Str,
        };
        let mut scalar = kind.resolve(&text.value).unwrap_or_else(|message| {
            self.error(pos, ErrorCode::TagResolveFailed, message);
            ScalarData {
                value: text.value.as_str().into(),
                ..ScalarData::default()
            }
        });
        scalar.meta.range = Some(text.range);
        scalar.source = Some(text.value);
        scalar.style = text.style;
        scalar.meta.tag = tag_name;
        scalar.format = kind.format();
        scalar.meta.comment = text.comment;
        Scalar::new(scalar).into()
    }

    /// `mapIncludes`
    fn map_includes(items: &[crate::nodes::Pair], search: &Node) -> bool {
        items.iter().any(|pair| match (&pair.key, search) {
            (Node::Scalar(a), Node::Scalar(b)) => a.borrow().value.strict_equals(&b.borrow().value),
            _ => false,
        })
    }
}

/// The kind of map or sequence a tag's own node class is.
fn map_kind(tag: Option<TagKind>) -> MapKind {
    if tag == Some(TagKind::Set) {
        MapKind::Set
    } else {
        MapKind::Map
    }
}

fn seq_kind(tag: Option<TagKind>) -> SeqKind {
    if tag == Some(TagKind::Omap) {
        SeqKind::OrderedMap
    } else {
        SeqKind::Seq
    }
}
