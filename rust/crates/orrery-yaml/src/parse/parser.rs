//! Builds the concrete syntax tree from lexical tokens (`parse/parser.js`).

use super::cst::{CollItem, Cst, Prop, SourceToken, Token, TokenId, TokenType};
use super::lexer::{Lexeme, lex};

fn includes(list: &[SourceToken], kind: TokenType) -> bool {
    list.iter().any(|token| token.kind == kind)
}

fn is_empty_kind(kind: TokenType) -> bool {
    matches!(kind, TokenType::Space | TokenType::Comment | TokenType::Newline)
}

fn has_non_empty(list: &[SourceToken]) -> bool {
    list.iter().any(|token| !is_empty_kind(token.kind))
}

/// Takes the properties of the first key of a map off the end of `prev`.
fn first_key_start_props(prev: &mut Vec<SourceToken>) -> Vec<SourceToken> {
    let mut i = prev
        .iter()
        .rposition(|token| {
            matches!(
                token.kind,
                TokenType::DocStart
                    | TokenType::ExplicitKeyInd
                    | TokenType::MapValueInd
                    | TokenType::SeqItemInd
                    | TokenType::Newline
            )
        })
        .map_or(0, |i| i + 1);
    while prev.get(i).is_some_and(|token| token.kind == TokenType::Space) {
        i += 1;
    }
    prev.split_off(i)
}

pub(crate) fn parse_cst(text: &str) -> Cst {
    let mut parser = Parser {
        text,
        tokens: Vec::new(),
        out: Vec::new(),
        line_starts: vec![0],
        at_new_line: true,
        at_scalar: false,
        indent: 0,
        offset: 0,
        on_key_line: false,
        stack: Vec::new(),
        len: 0,
        kind: TokenType::Newline,
        again: false,
    };
    for lexeme in lex(text) {
        parser.next(lexeme);
    }
    while !parser.stack.is_empty() {
        parser.pop();
    }
    Cst {
        text: text.into(),
        tokens: parser.tokens,
        stream: parser.out,
        line_starts: parser.line_starts,
    }
}

struct Parser<'a> {
    text: &'a str,
    tokens: Vec<Token>,
    /// What the package's parser yields.
    out: Vec<TokenId>,
    line_starts: Vec<usize>,
    /// If true, space and sequence indicators count as indentation.
    at_new_line: bool,
    /// If true, next token is a scalar value.
    at_scalar: bool,
    /// Current indentation level.
    indent: usize,
    /// Current offset since the start of parsing.
    offset: usize,
    /// On the same line with a block map key.
    on_key_line: bool,
    /// Top indicates the node that's currently being built.
    stack: Vec<TokenId>,
    /// The length of the current token.
    len: usize,
    /// The type of the current token.
    kind: TokenType,
    /// What the token was given to has ended before it, so the next one down takes it.
    again: bool,
}

/// What `step` works on, by the token at the top of the stack.
enum Top {
    Stream,
    Document,
    Scalar,
    BlockScalar,
    BlockMap,
    BlockSeq,
    FlowCollection,
    DocEnd,
    Other,
}

impl Parser<'_> {
    /// Advance the parser by the source of one lexical token.
    fn next(&mut self, lexeme: Lexeme) {
        let len = match lexeme {
            Lexeme::Text(len) => len,
            _ => 1,
        };
        self.len = len;
        if self.at_scalar {
            self.at_scalar = false;
            self.step();
            self.offset += len;
            return;
        }
        let source = match lexeme {
            Lexeme::Text(_) => super::cst::slice(self.text, self.offset, len),
            Lexeme::Document => "\u{2}",
            Lexeme::FlowEnd => "\u{18}",
            Lexeme::Scalar => "\u{1f}",
        };
        let starts_with_space = source.starts_with(' ');
        let Some(kind) = TokenType::of(source) else {
            let message = format!("Not a YAML token: {source}");
            let source = SourceToken {
                kind: TokenType::Error,
                ..self.source_token()
            };
            let error = self.add(Token::Error { source, message });
            self.pop_token(error);
            self.offset += len;
            return;
        };
        if kind == TokenType::Scalar {
            self.at_new_line = false;
            self.at_scalar = true;
            self.kind = kind;
            return;
        }
        self.kind = kind;
        self.step();
        match kind {
            TokenType::Newline => {
                self.at_new_line = true;
                self.indent = 0;
                self.line_starts.push(self.offset + len);
            }
            TokenType::Space => {
                if self.at_new_line && starts_with_space {
                    self.indent += len;
                }
            }
            TokenType::ExplicitKeyInd | TokenType::MapValueInd | TokenType::SeqItemInd => {
                if self.at_new_line {
                    self.indent += len;
                }
            }
            TokenType::DocMode | TokenType::FlowErrorEnd => return,
            _ => self.at_new_line = false,
        }
        self.offset += len;
    }

    fn source_token(&self) -> SourceToken {
        SourceToken {
            kind: self.kind,
            offset: self.offset,
            indent: self.indent,
            len: self.len,
        }
    }

    fn add(&mut self, token: Token) -> TokenId {
        self.tokens.push(token);
        self.tokens.len() - 1
    }

    fn push(&mut self, token: Token) {
        let id = self.add(token);
        self.stack.push(id);
    }

    fn emit(&mut self, token: Token) {
        let id = self.add(token);
        self.out.push(id);
    }

    fn error(&self, message: String) -> Token {
        Token::Error {
            source: self.source_token(),
            message,
        }
    }

    /// The `n`th token from the top of the stack, counted from 1.
    fn peek(&self, n: usize) -> Option<TokenId> {
        self.stack.len().checked_sub(n).map(|i| self.stack[i])
    }

    fn items_mut(&mut self, id: TokenId) -> &mut Vec<CollItem> {
        match &mut self.tokens[id] {
            Token::BlockMap { items, .. } | Token::BlockSeq { items, .. } | Token::FlowCollection { items, .. } => {
                items
            }
            other => unreachable!("{:?} has no items", other.kind()),
        }
    }

    fn last_item(&self, id: TokenId) -> Option<&CollItem> {
        self.tokens[id].items().last()
    }

    fn last_item_mut(&mut self, id: TokenId) -> &mut CollItem {
        let items = self.items_mut(id);
        if items.is_empty() {
            items.push(CollItem::default());
        }
        let last = items.len() - 1;
        &mut items[last]
    }

    fn add_item(&mut self, id: TokenId, item: CollItem) {
        self.items_mut(id).push(item);
    }

    fn is_flow_token(&self, id: Option<TokenId>) -> bool {
        id.is_some_and(|id| {
            matches!(
                self.tokens[id].kind(),
                TokenType::Alias
                    | TokenType::Scalar
                    | TokenType::SingleQuotedScalar
                    | TokenType::DoubleQuotedScalar
                    | TokenType::FlowCollection
            )
        })
    }

    /// `token.end`, where the token has one.
    fn end_mut(&mut self, id: TokenId) -> Option<&mut Vec<SourceToken>> {
        match &mut self.tokens[id] {
            Token::FlowCollection { end, .. } => Some(end),
            Token::FlowScalar { end, .. } | Token::Document { end, .. } | Token::DocEnd { end, .. } => end.as_mut(),
            _ => None,
        }
    }

    /// `if (token.end) token.end.push(...tokens) else token.end = tokens`
    fn push_end(&mut self, id: TokenId, added: Vec<SourceToken>) {
        match &mut self.tokens[id] {
            Token::FlowCollection { end, .. } => end.extend(added),
            Token::FlowScalar { end, .. } | Token::Document { end, .. } | Token::DocEnd { end, .. } => {
                end.get_or_insert_default().extend(added);
            }
            _ => {}
        }
    }

    /// Give the current token to the innermost open node. Where the token ends that node, the
    /// package calls itself for the next one, and Node runs out of stack at some depth. This is a
    /// loop, so text nested without limit cannot end the process; the composer refuses it.
    fn step(&mut self) {
        loop {
            self.again = false;
            self.step_once();
            if !self.again {
                return;
            }
        }
    }

    /// End the innermost open node; the current token goes to the one around it. The last thing
    /// a step does.
    fn pop_and_step(&mut self) {
        self.pop();
        self.again = true;
    }

    fn step_once(&mut self) {
        let top = self.peek(1);
        let kind = match top.map(|id| &self.tokens[id]) {
            None => Top::Stream,
            Some(Token::Document { .. }) => Top::Document,
            Some(Token::FlowScalar { .. }) => Top::Scalar,
            Some(Token::BlockScalar { .. }) => Top::BlockScalar,
            Some(Token::BlockMap { .. }) => Top::BlockMap,
            Some(Token::BlockSeq { .. }) => Top::BlockSeq,
            Some(Token::FlowCollection { .. }) => Top::FlowCollection,
            Some(Token::DocEnd { .. }) => Top::DocEnd,
            Some(_) => Top::Other,
        };
        if self.kind == TokenType::DocEnd && !matches!(kind, Top::DocEnd) {
            while !self.stack.is_empty() {
                self.pop();
            }
            self.push(Token::DocEnd {
                offset: self.offset,
                len: self.len,
                end: None,
            });
            return;
        }
        let Some(top) = top else { return self.stream() };
        match kind {
            Top::Document => self.document(top),
            Top::Scalar => self.scalar(top),
            Top::BlockScalar => self.block_scalar(top),
            Top::BlockMap => self.block_map(top),
            Top::BlockSeq => self.block_sequence(top),
            Top::FlowCollection => self.flow_collection(top),
            Top::DocEnd => self.document_end(top),
            Top::Stream | Top::Other => self.pop(),
        }
    }

    fn pop(&mut self) {
        match self.stack.pop() {
            Some(id) => self.pop_token(id),
            None => {
                let message = "Tried to pop an empty stack".to_owned();
                let source = SourceToken {
                    kind: TokenType::Error,
                    len: 0,
                    ..self.source_token()
                };
                self.emit(Token::Error { source, message });
            }
        }
    }

    fn pop_error(&mut self, message: String) {
        let error = self.error(message);
        let id = self.add(error);
        self.pop_token(id);
    }

    /// Put a finished token where it belongs in the one at the top of the stack.
    fn pop_token(&mut self, id: TokenId) {
        let Some(top) = self.peek(1) else {
            self.out.push(id);
            return;
        };
        let top_indent = self.tokens[top].indent().unwrap_or(0);
        let top_is_document = matches!(self.tokens[top], Token::Document { .. });
        match &mut self.tokens[id] {
            // Block scalars use their parent rather than header indent
            Token::BlockScalar { indent, .. } => *indent = top_indent,
            // Ignore all indent for top-level flow collections
            Token::FlowCollection { indent, .. } if top_is_document => *indent = 0,
            _ => {}
        }
        self.fix_flow_seq_items(id);
        match &mut self.tokens[top] {
            Token::Document { value, .. } => *value = Some(id),
            Token::BlockScalar { props, .. } => props.push(Prop::Error(id)),
            Token::BlockMap { .. } => {
                let it = self.last_item_mut(top);
                if it.value.is_some() {
                    self.add_item(
                        top,
                        CollItem {
                            key: Some(id),
                            sep: Some(Vec::new()),
                            ..CollItem::default()
                        },
                    );
                    self.on_key_line = true;
                    return;
                } else if it.sep.is_some() {
                    it.value = Some(id);
                } else {
                    it.key = Some(id);
                    it.sep = Some(Vec::new());
                    self.on_key_line = !it.explicit_key;
                    return;
                }
            }
            Token::BlockSeq { .. } => {
                let it = self.last_item_mut(top);
                if it.value.is_some() {
                    self.add_item(
                        top,
                        CollItem {
                            value: Some(id),
                            ..CollItem::default()
                        },
                    );
                } else {
                    it.value = Some(id);
                }
            }
            Token::FlowCollection { items, .. } => {
                match items.last_mut() {
                    Some(it) if it.value.is_none() => {
                        if it.sep.is_some() {
                            it.value = Some(id);
                        } else {
                            it.key = Some(id);
                            it.sep = Some(Vec::new());
                        }
                    }
                    _ => items.push(CollItem {
                        key: Some(id),
                        sep: Some(Vec::new()),
                        ..CollItem::default()
                    }),
                }
                return;
            }
            _ => {
                self.pop();
                self.pop_token(id);
                return;
            }
        }
        if !self.tokens[id].is_block_collection() {
            return;
        }
        let token_indent = self.tokens[id].indent().unwrap_or(0);
        let moves = self.last_item(id).is_some_and(|last| {
            last.sep.is_none()
                && last.value.is_none()
                && !last.start.is_empty()
                && !has_non_empty(&last.start)
                && (token_indent == 0
                    || last
                        .start
                        .iter()
                        .all(|st| st.kind != TokenType::Comment || st.indent < token_indent))
        });
        if !moves {
            return;
        }
        let start = self.items_mut(id).pop().map(|last| last.start).unwrap_or_default();
        match &mut self.tokens[top] {
            Token::Document { end, .. } => *end = Some(start),
            _ => self.add_item(
                top,
                CollItem {
                    start,
                    ..CollItem::default()
                },
            ),
        }
    }

    fn stream(&mut self) {
        match self.kind {
            TokenType::DirectiveLine => self.emit(Token::Directive {
                offset: self.offset,
                len: self.len,
            }),
            TokenType::ByteOrderMark | TokenType::Space | TokenType::Comment | TokenType::Newline => {
                self.emit(Token::Source(self.source_token()));
            }
            TokenType::DocMode | TokenType::DocStart => {
                let start = if self.kind == TokenType::DocStart {
                    vec![self.source_token()]
                } else {
                    Vec::new()
                };
                self.push(Token::Document {
                    offset: self.offset,
                    start,
                    value: None,
                    end: None,
                });
            }
            kind => {
                let error = self.error(format!("Unexpected {} token in YAML stream", kind.as_str()));
                self.emit(error);
            }
        }
    }

    fn document(&mut self, id: TokenId) {
        let source_token = self.source_token();
        let Token::Document { start, value, .. } = &mut self.tokens[id] else {
            return;
        };
        if value.is_some() {
            return self.line_end(id);
        }
        match self.kind {
            TokenType::DocStart => {
                if has_non_empty(start) {
                    self.pop_and_step();
                } else {
                    start.push(source_token);
                }
                return;
            }
            TokenType::Anchor | TokenType::Tag | TokenType::Space | TokenType::Comment | TokenType::Newline => {
                start.push(source_token);
                return;
            }
            _ => {}
        }
        if let Some(value) = self.start_block_value(id) {
            self.push(value);
        } else {
            let error = self.error(format!("Unexpected {} token in YAML document", self.kind.as_str()));
            self.emit(error);
        }
    }

    /// Turn the token at the top of the stack into the first key of a new block map.
    fn start_map_with_key(&mut self, key: TokenId, mut sep: Vec<SourceToken>) {
        let start = match self.peek(2) {
            Some(parent) => self.take_first_key_start_props(parent),
            None => Vec::new(),
        };
        sep.push(self.source_token());
        let (offset, indent) = (self.tokens[key].offset(), self.tokens[key].indent().unwrap_or(0));
        self.on_key_line = true;
        self.stack.pop();
        self.push(Token::BlockMap {
            offset,
            indent,
            items: vec![CollItem {
                start,
                key: Some(key),
                sep: Some(sep),
                ..CollItem::default()
            }],
        });
    }

    fn scalar(&mut self, id: TokenId) {
        if self.kind != TokenType::MapValueInd {
            return self.line_end(id);
        }
        let Token::FlowScalar { end, .. } = &mut self.tokens[id] else {
            return;
        };
        let sep = end.take().unwrap_or_default();
        self.start_map_with_key(id, sep);
    }

    fn block_scalar(&mut self, id: TokenId) {
        let source_token = self.source_token();
        match self.kind {
            TokenType::Space | TokenType::Comment | TokenType::Newline => {
                if let Token::BlockScalar { props, .. } = &mut self.tokens[id] {
                    props.push(Prop::Source(source_token));
                }
            }
            TokenType::Scalar => {
                if let Token::BlockScalar { source, .. } = &mut self.tokens[id] {
                    *source = (source_token.offset, source_token.len);
                }
                // block-scalar source includes trailing newline
                self.at_new_line = true;
                self.indent = 0;
                self.count_new_lines();
                self.pop();
            }
            _ => {
                self.pop_and_step();
            }
        }
    }

    /// Report the line starts inside the current token.
    fn count_new_lines(&mut self) {
        let source = super::cst::slice(self.text, self.offset, self.len);
        let offset = self.offset;
        self.line_starts
            .extend(source.match_indices('\n').map(|(i, _)| offset + i + 1));
    }

    /// A newline, a space or a comment after an entry's value or between its parts.
    /// Returns `false` for any other token.
    fn block_map_space(&mut self, id: TokenId) -> bool {
        let source_token = self.source_token();
        let start_item = CollItem {
            start: vec![source_token],
            ..CollItem::default()
        };
        let map_indent = self.tokens[id].indent().unwrap_or(0);
        match self.kind {
            TokenType::Newline => {
                self.on_key_line = false;
                let it = self.last_item_mut(id);
                if let Some(value) = it.value {
                    match self.end_mut(value) {
                        Some(end) if end.last().is_some_and(|last| last.kind == TokenType::Comment) => {
                            end.push(source_token);
                        }
                        _ => self.add_item(id, start_item),
                    }
                } else if let Some(sep) = &mut it.sep {
                    sep.push(source_token);
                } else {
                    it.start.push(source_token);
                }
                true
            }
            TokenType::Space | TokenType::Comment => {
                let it = self.last_item_mut(id);
                if it.value.is_some() {
                    self.add_item(id, start_item);
                } else if let Some(sep) = &mut it.sep {
                    sep.push(source_token);
                } else if !self.move_indented_comment(id, map_indent) {
                    self.last_item_mut(id).start.push(source_token);
                }
                true
            }
            _ => false,
        }
    }

    /// A comment indented more than its collection belongs to the value before it. Moves the last
    /// entry's start and the comment there, when that value can hold them.
    fn move_indented_comment(&mut self, id: TokenId, indent: usize) -> bool {
        if self.kind != TokenType::Comment || self.indent <= indent {
            return false;
        }
        let items = self.tokens[id].items();
        let Some(it) = items.last() else { return false };
        if !it
            .start
            .iter()
            .all(|st| matches!(st.kind, TokenType::Newline | TokenType::Space))
        {
            return false;
        }
        let Some(value) = items.len().checked_sub(2).and_then(|i| items[i].value) else {
            return false;
        };
        if self.end_mut(value).is_none() {
            return false;
        }
        let mut moved = self.items_mut(id).pop().map(|it| it.start).unwrap_or_default();
        moved.push(self.source_token());
        self.push_end(value, moved);
        true
    }

    fn block_map(&mut self, id: TokenId) {
        if self.block_map_space(id) {
            return;
        }
        let map_indent = self.tokens[id].indent().unwrap_or(0);
        if self.indent < map_indent {
            return self.pop_and_step();
        }
        let source_token = self.source_token();
        let kind = self.kind;
        let at_map_indent = !self.on_key_line && self.indent == map_indent;
        let it = self.last_item_mut(id);
        let at_next_item = at_map_indent && (it.sep.is_some() || it.explicit_key) && kind != TokenType::SeqItemInd;
        // For empty nodes, assign newline-separated not indented empty tokens to following node
        let mut start = Vec::new();
        if at_next_item
            && it.value.is_none()
            && let Some(sep) = &mut it.sep
        {
            let mut nl = Vec::new();
            for (i, st) in sep.iter().enumerate() {
                match st.kind {
                    TokenType::Newline => nl.push(i),
                    TokenType::Space => {}
                    TokenType::Comment if st.indent <= map_indent => {}
                    _ => nl.clear(),
                }
            }
            if nl.len() >= 2 {
                start = sep.split_off(nl[1]);
            }
        }
        let new_map = |this: &Self, item: CollItem| Token::BlockMap {
            offset: this.offset,
            indent: this.indent,
            items: vec![item],
        };
        match kind {
            TokenType::Anchor | TokenType::Tag => {
                if at_next_item || it.value.is_some() {
                    start.push(source_token);
                    self.add_item(
                        id,
                        CollItem {
                            start,
                            ..CollItem::default()
                        },
                    );
                    self.on_key_line = true;
                } else if let Some(sep) = &mut it.sep {
                    sep.push(source_token);
                } else {
                    it.start.push(source_token);
                }
            }
            TokenType::ExplicitKeyInd => {
                if it.sep.is_none() && !it.explicit_key {
                    it.start.push(source_token);
                    it.explicit_key = true;
                } else if at_next_item || it.value.is_some() {
                    start.push(source_token);
                    self.add_item(
                        id,
                        CollItem {
                            start,
                            explicit_key: true,
                            ..CollItem::default()
                        },
                    );
                } else {
                    let item = CollItem {
                        start: vec![source_token],
                        explicit_key: true,
                        ..CollItem::default()
                    };
                    let map = new_map(self, item);
                    self.push(map);
                }
                self.on_key_line = true;
            }
            TokenType::MapValueInd => {
                self.map_value_ind(id, start, at_next_item);
                self.on_key_line = true;
            }
            TokenType::Alias | TokenType::Scalar | TokenType::SingleQuotedScalar | TokenType::DoubleQuotedScalar => {
                let as_new_item = at_next_item || it.value.is_some();
                let as_value = it.sep.is_some();
                let scalar = self.flow_scalar();
                if as_new_item {
                    let key = self.add(scalar);
                    self.add_item(
                        id,
                        CollItem {
                            start,
                            key: Some(key),
                            sep: Some(Vec::new()),
                            ..CollItem::default()
                        },
                    );
                    self.on_key_line = true;
                } else if as_value {
                    self.push(scalar);
                } else {
                    let key = self.add(scalar);
                    let it = self.last_item_mut(id);
                    it.key = Some(key);
                    it.sep = Some(Vec::new());
                    self.on_key_line = true;
                }
            }
            _ => {
                let seq_on_key_line =
                    !it.explicit_key && it.sep.as_ref().is_some_and(|sep| !includes(sep, TokenType::Newline));
                match self.start_block_value(id) {
                    Some(Token::BlockSeq { .. }) if seq_on_key_line => {
                        self.pop_error("Unexpected block-seq-ind on same line with key".to_owned());
                    }
                    Some(value) => {
                        if at_map_indent && !matches!(value, Token::BlockSeq { .. }) {
                            self.add_item(
                                id,
                                CollItem {
                                    start,
                                    ..CollItem::default()
                                },
                            );
                        }
                        self.push(value);
                    }
                    None => {
                        self.pop_and_step();
                    }
                }
            }
        }
    }

    /// A `:` in a block map.
    fn map_value_ind(&mut self, id: TokenId, mut start: Vec<SourceToken>, at_next_item: bool) {
        let source_token = self.source_token();
        let (offset, indent) = (self.offset, self.indent);
        let sep = || Some(vec![source_token]);
        let empty_key = |start: Vec<SourceToken>| CollItem {
            start,
            sep: Some(vec![source_token]),
            ..CollItem::default()
        };
        let new_map = |item: CollItem| Token::BlockMap {
            offset,
            indent,
            items: vec![item],
        };
        let key = self.last_item(id).and_then(|it| it.key);
        let key_is_flow_token = self.is_flow_token(key);
        let it = self.last_item_mut(id);
        let has_value = it.value.is_some();
        let explicit_key = it.explicit_key;
        let Some(it_sep) = &mut it.sep else {
            if explicit_key && !includes(&it.start, TokenType::Newline) {
                let start = first_key_start_props(&mut it.start);
                self.push(new_map(empty_key(start)));
            } else {
                it.key = None;
                it.sep = sep();
            }
            return;
        };
        if explicit_key {
            if has_value {
                self.add_item(id, empty_key(Vec::new()));
            } else if includes(it_sep, TokenType::MapValueInd) {
                self.push(new_map(empty_key(start)));
            } else if key_is_flow_token && !includes(it_sep, TokenType::Newline) {
                let mut key_sep = it.sep.take().unwrap_or_default();
                key_sep.push(source_token);
                let key = it.key.take();
                let start = first_key_start_props(&mut it.start);
                self.push(new_map(CollItem {
                    start,
                    key,
                    sep: Some(key_sep),
                    ..CollItem::default()
                }));
            } else {
                // Not actually at next item
                it_sep.append(&mut start);
                it_sep.push(source_token);
            }
        } else if has_value || at_next_item {
            self.add_item(id, empty_key(start));
        } else if includes(it_sep, TokenType::MapValueInd) {
            self.push(new_map(empty_key(Vec::new())));
        } else {
            it_sep.push(source_token);
        }
    }

    fn block_sequence(&mut self, id: TokenId) {
        let source_token = self.source_token();
        let start_item = CollItem {
            start: vec![source_token],
            ..CollItem::default()
        };
        let seq_indent = self.tokens[id].indent().unwrap_or(0);
        let parser_indent = self.indent;
        let kind = self.kind;
        let it = self.last_item_mut(id);
        match kind {
            TokenType::Newline => {
                if let Some(value) = it.value {
                    match self.end_mut(value) {
                        Some(end) if end.last().is_some_and(|last| last.kind == TokenType::Comment) => {
                            end.push(source_token);
                        }
                        _ => self.add_item(id, start_item),
                    }
                } else {
                    it.start.push(source_token);
                }
                return;
            }
            TokenType::Space | TokenType::Comment => {
                if it.value.is_some() {
                    self.add_item(id, start_item);
                } else if !self.move_indented_comment(id, seq_indent) {
                    self.last_item_mut(id).start.push(source_token);
                }
                return;
            }
            TokenType::Anchor | TokenType::Tag if it.value.is_none() && parser_indent > seq_indent => {
                it.start.push(source_token);
                return;
            }
            TokenType::SeqItemInd if parser_indent == seq_indent => {
                if it.value.is_some() || includes(&it.start, TokenType::SeqItemInd) {
                    self.add_item(id, start_item);
                } else {
                    it.start.push(source_token);
                }
                return;
            }
            _ => {}
        }
        if parser_indent > seq_indent
            && let Some(value) = self.start_block_value(id)
        {
            self.push(value);
            return;
        }
        self.pop_and_step();
    }

    fn flow_collection(&mut self, id: TokenId) {
        if self.kind == TokenType::FlowErrorEnd {
            loop {
                self.pop();
                let next = self.peek(1);
                if !next.is_some_and(|id| matches!(self.tokens[id], Token::FlowCollection { .. })) {
                    break;
                }
            }
            return;
        }
        let source_token = self.source_token();
        let Token::FlowCollection {
            indent: fc_indent,
            items,
            end,
            ..
        } = &mut self.tokens[id]
        else {
            return;
        };
        let fc_indent = *fc_indent;
        if !end.is_empty() {
            return self.after_flow_collection(id, fc_indent);
        }
        let start_item = CollItem {
            start: vec![source_token],
            ..CollItem::default()
        };
        // An entry that has no value yet.
        let open = items.last_mut().filter(|it| it.value.is_none());
        match self.kind {
            TokenType::Comma | TokenType::ExplicitKeyInd => match items.last_mut() {
                Some(it) if it.sep.is_none() => it.start.push(source_token),
                _ => items.push(start_item),
            },
            TokenType::MapValueInd => match open {
                Some(it) => {
                    if let Some(sep) = &mut it.sep {
                        sep.push(source_token);
                    } else {
                        it.key = None;
                        it.sep = Some(vec![source_token]);
                    }
                }
                None => items.push(CollItem {
                    sep: Some(vec![source_token]),
                    ..CollItem::default()
                }),
            },
            TokenType::Space | TokenType::Comment | TokenType::Newline | TokenType::Anchor | TokenType::Tag => {
                match open {
                    Some(it) => it.sep.as_mut().unwrap_or(&mut it.start).push(source_token),
                    None => items.push(start_item),
                }
            }
            TokenType::Alias | TokenType::Scalar | TokenType::SingleQuotedScalar | TokenType::DoubleQuotedScalar => {
                let as_value = open.as_ref().is_some_and(|it| it.sep.is_some());
                let as_key = open.is_some() && !as_value;
                let scalar = self.flow_scalar();
                if as_value {
                    self.push(scalar);
                } else {
                    let key = Some(self.add(scalar));
                    if as_key {
                        let it = self.last_item_mut(id);
                        it.key = key;
                        it.sep = Some(Vec::new());
                    } else {
                        self.add_item(
                            id,
                            CollItem {
                                key,
                                sep: Some(Vec::new()),
                                ..CollItem::default()
                            },
                        );
                    }
                }
            }
            TokenType::FlowMapEnd | TokenType::FlowSeqEnd => end.push(source_token),
            _ => match self.start_block_value(id) {
                Some(value) => self.push(value),
                None => {
                    self.pop_and_step();
                }
            },
        }
    }

    /// A token after a flow collection's closing bracket.
    fn after_flow_collection(&mut self, id: TokenId, fc_indent: usize) {
        let parent = self.peek(2).map(|parent| &self.tokens[parent]);
        let ends = match parent {
            Some(Token::BlockMap { indent, items, .. }) => {
                (self.kind == TokenType::MapValueInd && *indent == fc_indent)
                    || (self.kind == TokenType::Newline && items.last().is_none_or(|it| it.sep.is_none()))
            }
            _ => false,
        };
        if ends {
            self.pop_and_step();
        } else if self.kind == TokenType::MapValueInd && !matches!(parent, Some(Token::FlowCollection { .. })) {
            self.fix_flow_seq_items(id);
            let sep = match &mut self.tokens[id] {
                Token::FlowCollection { end, .. } => end.split_off(1),
                _ => Vec::new(),
            };
            self.start_map_with_key(id, sep);
        } else {
            self.line_end(id);
        }
    }

    /// An entry of a flow sequence that turned out to have no `:` is a value, not a key.
    fn fix_flow_seq_items(&mut self, id: TokenId) {
        let Token::FlowCollection { start, items, .. } = &mut self.tokens[id] else {
            return;
        };
        if start.kind != TokenType::FlowSeqStart {
            return;
        }
        let mut ends = Vec::new();
        for (i, it) in items.iter_mut().enumerate() {
            let is_value = it.value.is_none()
                && !includes(&it.start, TokenType::ExplicitKeyInd)
                && it
                    .sep
                    .as_ref()
                    .is_some_and(|sep| !includes(sep, TokenType::MapValueInd));
            if is_value {
                it.value = it.key.take();
                ends.push((i, it.value, it.sep.take().unwrap_or_default()));
            }
        }
        for (i, value, sep) in ends {
            match value {
                Some(value) if self.is_flow_token(Some(value)) => self.push_end(value, sep),
                _ => self.items_mut(id)[i].start.extend(sep),
            }
        }
    }

    fn flow_scalar(&mut self) -> Token {
        self.count_new_lines();
        Token::FlowScalar {
            source: self.source_token(),
            end: None,
        }
    }

    fn take_first_key_start_props(&mut self, parent: TokenId) -> Vec<SourceToken> {
        match &mut self.tokens[parent] {
            Token::Document { start, .. } => first_key_start_props(start),
            Token::BlockMap { items, .. } => items.last_mut().map_or_else(Vec::new, |it| {
                first_key_start_props(it.sep.as_mut().unwrap_or(&mut it.start))
            }),
            Token::BlockSeq { items, .. } => items
                .last_mut()
                .map_or_else(Vec::new, |it| first_key_start_props(&mut it.start)),
            _ => Vec::new(),
        }
    }

    fn start_block_value(&mut self, parent: TokenId) -> Option<Token> {
        let source_token = self.source_token();
        let (offset, indent) = (self.offset, self.indent);
        Some(match self.kind {
            TokenType::Alias | TokenType::Scalar | TokenType::SingleQuotedScalar | TokenType::DoubleQuotedScalar => {
                self.flow_scalar()
            }
            TokenType::BlockScalarHeader => Token::BlockScalar {
                offset,
                indent,
                props: vec![Prop::Source(source_token)],
                source: (source_token.end(), 0),
            },
            TokenType::FlowMapStart | TokenType::FlowSeqStart => Token::FlowCollection {
                offset,
                indent,
                start: source_token,
                items: Vec::new(),
                end: Vec::new(),
            },
            TokenType::SeqItemInd => Token::BlockSeq {
                offset,
                indent,
                items: vec![CollItem {
                    start: vec![source_token],
                    ..CollItem::default()
                }],
            },
            TokenType::ExplicitKeyInd => {
                self.on_key_line = true;
                let mut start = self.take_first_key_start_props(parent);
                start.push(source_token);
                Token::BlockMap {
                    offset,
                    indent,
                    items: vec![CollItem {
                        start,
                        explicit_key: true,
                        ..CollItem::default()
                    }],
                }
            }
            TokenType::MapValueInd => {
                self.on_key_line = true;
                let start = self.take_first_key_start_props(parent);
                Token::BlockMap {
                    offset,
                    indent,
                    items: vec![CollItem {
                        start,
                        sep: Some(vec![source_token]),
                        ..CollItem::default()
                    }],
                }
            }
            _ => return None,
        })
    }

    fn document_end(&mut self, id: TokenId) {
        if self.kind == TokenType::DocMode {
            return;
        }
        self.push_end(id, vec![self.source_token()]);
        if self.kind == TokenType::Newline {
            self.pop();
        }
    }

    fn line_end(&mut self, id: TokenId) {
        match self.kind {
            TokenType::Comma
            | TokenType::DocStart
            | TokenType::DocEnd
            | TokenType::FlowSeqEnd
            | TokenType::FlowMapEnd
            | TokenType::MapValueInd => {
                self.pop_and_step();
            }
            kind => {
                // all other values are errors
                if kind == TokenType::Newline {
                    self.on_key_line = false;
                }
                self.push_end(id, vec![self.source_token()]);
                if kind == TokenType::Newline {
                    self.pop();
                }
            }
        }
    }
}
