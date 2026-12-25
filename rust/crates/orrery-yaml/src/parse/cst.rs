//! The concrete syntax tree. Its tokens live in one list and refer to each other by index, so
//! text nested without limit costs memory but never stack.

use std::rc::Rc;

/// What a token is: the lexical kinds first, then those the parser builds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenType {
    ByteOrderMark,
    DocMode,
    FlowErrorEnd,
    Scalar,
    DocStart,
    DocEnd,
    Newline,
    SeqItemInd,
    ExplicitKeyInd,
    MapValueInd,
    FlowMapStart,
    FlowMapEnd,
    FlowSeqStart,
    FlowSeqEnd,
    Comma,
    Space,
    Comment,
    DirectiveLine,
    Alias,
    Anchor,
    Tag,
    SingleQuotedScalar,
    DoubleQuotedScalar,
    BlockScalarHeader,
    Document,
    Directive,
    BlockScalar,
    BlockMap,
    BlockSeq,
    FlowCollection,
    Error,
}

impl TokenType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ByteOrderMark => "byte-order-mark",
            Self::DocMode => "doc-mode",
            Self::FlowErrorEnd => "flow-error-end",
            Self::Scalar => "scalar",
            Self::DocStart => "doc-start",
            Self::DocEnd => "doc-end",
            Self::Newline => "newline",
            Self::SeqItemInd => "seq-item-ind",
            Self::ExplicitKeyInd => "explicit-key-ind",
            Self::MapValueInd => "map-value-ind",
            Self::FlowMapStart => "flow-map-start",
            Self::FlowMapEnd => "flow-map-end",
            Self::FlowSeqStart => "flow-seq-start",
            Self::FlowSeqEnd => "flow-seq-end",
            Self::Comma => "comma",
            Self::Space => "space",
            Self::Comment => "comment",
            Self::DirectiveLine => "directive-line",
            Self::Alias => "alias",
            Self::Anchor => "anchor",
            Self::Tag => "tag",
            Self::SingleQuotedScalar => "single-quoted-scalar",
            Self::DoubleQuotedScalar => "double-quoted-scalar",
            Self::BlockScalarHeader => "block-scalar-header",
            Self::Document => "document",
            Self::Directive => "directive",
            Self::BlockScalar => "block-scalar",
            Self::BlockMap => "block-map",
            Self::BlockSeq => "block-seq",
            Self::FlowCollection => "flow-collection",
            Self::Error => "error",
        }
    }

    /// The type of a slice of the source; `None` for text that is no token.
    pub(crate) fn of(source: &str) -> Option<Self> {
        Some(match source {
            "\u{feff}" => Self::ByteOrderMark,
            "\u{2}" => Self::DocMode,
            "\u{18}" => Self::FlowErrorEnd,
            "\u{1f}" => Self::Scalar,
            "---" => Self::DocStart,
            "..." => Self::DocEnd,
            "" | "\n" | "\r\n" => Self::Newline,
            "-" => Self::SeqItemInd,
            "?" => Self::ExplicitKeyInd,
            ":" => Self::MapValueInd,
            "{" => Self::FlowMapStart,
            "}" => Self::FlowMapEnd,
            "[" => Self::FlowSeqStart,
            "]" => Self::FlowSeqEnd,
            "," => Self::Comma,
            _ => match source.as_bytes()[0] {
                b' ' | b'\t' => Self::Space,
                b'#' => Self::Comment,
                b'%' => Self::DirectiveLine,
                b'*' => Self::Alias,
                b'&' => Self::Anchor,
                b'!' => Self::Tag,
                b'\'' => Self::SingleQuotedScalar,
                b'"' => Self::DoubleQuotedScalar,
                b'|' | b'>' => Self::BlockScalarHeader,
                _ => return None,
            },
        })
    }
}

/// A lexical token: a slice of the source and the indentation it was found at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceToken {
    pub kind: TokenType,
    pub offset: usize,
    pub indent: usize,
    pub(crate) len: usize,
}

impl SourceToken {
    pub(crate) fn end(&self) -> usize {
        self.offset + self.len
    }

    pub(crate) fn source<'a>(&self, text: &'a str) -> &'a str {
        match self.kind {
            TokenType::DocMode => "\u{2}",
            TokenType::FlowErrorEnd => "\u{18}",
            _ => slice(text, self.offset, self.len),
        }
    }
}

pub(crate) fn slice(text: &str, offset: usize, len: usize) -> &str {
    text.get(offset..offset + len).unwrap_or("")
}

pub(crate) type TokenId = usize;

/// One entry of a collection. A sequence uses `start` and `value` only.
#[derive(Clone, Debug, Default)]
pub(crate) struct CollItem {
    pub start: Vec<SourceToken>,
    pub explicit_key: bool,
    pub key: Option<TokenId>,
    /// `Some` once the entry has a key or a `:`.
    pub sep: Option<Vec<SourceToken>>,
    pub value: Option<TokenId>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Prop {
    Source(SourceToken),
    Error(TokenId),
}

#[derive(Clone, Debug)]
pub(crate) enum Token {
    /// A lexical token between documents.
    Source(SourceToken),
    Directive {
        offset: usize,
        len: usize,
    },
    Document {
        offset: usize,
        start: Vec<SourceToken>,
        value: Option<TokenId>,
        end: Option<Vec<SourceToken>>,
    },
    DocEnd {
        offset: usize,
        len: usize,
        end: Option<Vec<SourceToken>>,
    },
    /// An alias, or a plain or quoted scalar: `source.kind` says which.
    FlowScalar {
        source: SourceToken,
        end: Option<Vec<SourceToken>>,
    },
    BlockScalar {
        offset: usize,
        indent: usize,
        props: Vec<Prop>,
        /// Where the text is, which is after the header.
        source: (usize, usize),
    },
    BlockMap {
        offset: usize,
        indent: usize,
        items: Vec<CollItem>,
    },
    BlockSeq {
        offset: usize,
        indent: usize,
        items: Vec<CollItem>,
    },
    FlowCollection {
        offset: usize,
        indent: usize,
        start: SourceToken,
        items: Vec<CollItem>,
        end: Vec<SourceToken>,
    },
    Error {
        source: SourceToken,
        message: String,
    },
}

impl Token {
    pub fn kind(&self) -> TokenType {
        match self {
            Self::Source(token) => token.kind,
            Self::Directive { .. } => TokenType::Directive,
            Self::Document { .. } => TokenType::Document,
            Self::DocEnd { .. } => TokenType::DocEnd,
            Self::FlowScalar { source, .. } => source.kind,
            Self::BlockScalar { .. } => TokenType::BlockScalar,
            Self::BlockMap { .. } => TokenType::BlockMap,
            Self::BlockSeq { .. } => TokenType::BlockSeq,
            Self::FlowCollection { .. } => TokenType::FlowCollection,
            Self::Error { .. } => TokenType::Error,
        }
    }

    pub fn offset(&self) -> usize {
        match self {
            Self::Source(token) | Self::FlowScalar { source: token, .. } | Self::Error { source: token, .. } => {
                token.offset
            }
            Self::Directive { offset, .. }
            | Self::Document { offset, .. }
            | Self::DocEnd { offset, .. }
            | Self::BlockScalar { offset, .. }
            | Self::BlockMap { offset, .. }
            | Self::BlockSeq { offset, .. }
            | Self::FlowCollection { offset, .. } => *offset,
        }
    }

    pub fn indent(&self) -> Option<usize> {
        match self {
            Self::Source(token) | Self::FlowScalar { source: token, .. } => Some(token.indent),
            Self::BlockScalar { indent, .. }
            | Self::BlockMap { indent, .. }
            | Self::BlockSeq { indent, .. }
            | Self::FlowCollection { indent, .. } => Some(*indent),
            _ => None,
        }
    }

    /// The length of the token's own `source`; collections and documents have none.
    pub fn source_len(&self) -> Option<usize> {
        match self {
            Self::Source(token) | Self::FlowScalar { source: token, .. } | Self::Error { source: token, .. } => {
                Some(token.len)
            }
            Self::Directive { len, .. } | Self::DocEnd { len, .. } => Some(*len),
            Self::BlockScalar { source, .. } => Some(source.1),
            _ => None,
        }
    }

    pub fn items(&self) -> &[CollItem] {
        match self {
            Self::BlockMap { items, .. } | Self::BlockSeq { items, .. } | Self::FlowCollection { items, .. } => items,
            _ => &[],
        }
    }

    pub fn is_block_collection(&self) -> bool {
        matches!(self, Self::BlockMap { .. } | Self::BlockSeq { .. })
    }
}

/// A parsed text and all its tokens.
#[derive(Debug)]
pub(crate) struct Cst {
    pub text: Box<str>,
    pub tokens: Vec<Token>,
    /// The tokens at the top of the stream, in order.
    pub stream: Vec<TokenId>,
    /// Where the parser saw each line start.
    pub line_starts: Vec<usize>,
}

/// The source token a node was made from, kept when `keep_source_tokens` is set.
#[derive(Clone, Debug)]
pub struct SrcToken {
    pub(crate) cst: Rc<Cst>,
    pub(crate) id: TokenId,
}

impl SrcToken {
    fn token(&self) -> &Token {
        &self.cst.tokens[self.id]
    }

    pub fn kind(&self) -> TokenType {
        self.token().kind()
    }

    pub fn offset(&self) -> usize {
        self.token().offset()
    }

    /// Block and flow collections, and scalars, have an indentation.
    pub fn indent(&self) -> Option<usize> {
        self.token().indent()
    }

    /// How many entries a collection's token has. Comments after the last item can make this more
    /// than the node's own.
    pub fn item_count(&self) -> usize {
        self.token().items().len()
    }

    /// The tokens before an entry's key or value: `items[index].start`.
    pub fn item_start(&self, index: usize) -> Option<&[SourceToken]> {
        self.token().items().get(index).map(|item| item.start.as_slice())
    }

    /// The closing bracket of a flow collection and what follows it on the line.
    pub fn end(&self) -> &[SourceToken] {
        match self.token() {
            Token::FlowCollection { end, .. } => end,
            Token::FlowScalar { end: Some(end), .. } => end,
            _ => &[],
        }
    }
}

/// The entry a pair was made from.
#[derive(Clone, Debug)]
pub struct SrcItem {
    pub(crate) collection: SrcToken,
    pub(crate) index: usize,
}

impl SrcItem {
    pub fn start(&self) -> &[SourceToken] {
        self.collection.item_start(self.index).unwrap_or(&[])
    }
}
