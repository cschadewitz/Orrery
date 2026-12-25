//! Splits the source into lexical tokens (`parse/lexer.js`).
//!
//! The package can lex text that arrives in pieces. Orrery always has the whole text, so what
//! only served that case is left out.

/// A slice of the source, or one of the three marks the lexer makes up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lexeme {
    /// `\x02`: a document starts with the next token.
    Document,
    /// `\x18`: flow mode ended where it should not have.
    FlowEnd,
    /// `\x1f`: the next token is a scalar value.
    Scalar,
    /// The next this many bytes of the source.
    Text(usize),
}

#[derive(Clone, Copy)]
enum State {
    Stream,
    BlockStart,
    Doc,
    Flow,
}

fn is_empty(ch: Option<u8>) -> bool {
    matches!(ch, None | Some(b' ' | b'\n' | b'\r' | b'\t'))
}

fn is_flow_indicator(ch: Option<u8>) -> bool {
    matches!(ch, Some(b',' | b'[' | b']' | b'{' | b'}'))
}

fn is_not_anchor_char(ch: Option<u8>) -> bool {
    is_empty(ch) || is_flow_indicator(ch)
}

fn is_tag_char(ch: u8) -> bool {
    ch.is_ascii_alphanumeric() || b"-#;/?:@&=+$_.!~*'()".contains(&ch)
}

const BOM: &[u8] = "\u{feff}".as_bytes();

pub(crate) fn lex(source: &str) -> Vec<Lexeme> {
    let mut lexer = Lexer {
        buffer: source.as_bytes(),
        pos: 0,
        out: Vec::new(),
        block_scalar_indent: -1,
        block_scalar_keep: false,
        flow_key: false,
        flow_level: 0,
        indent_next: 0,
        indent_value: 0,
        line_end_pos: None,
    };
    let mut next = State::Stream;
    while lexer.pos < lexer.buffer.len() {
        next = match next {
            State::Stream => lexer.parse_stream(),
            State::BlockStart => lexer.parse_block_start(),
            State::Doc => lexer.parse_document(),
            State::Flow => lexer.parse_flow_collection(),
        };
    }
    lexer.out
}

struct Lexer<'a> {
    buffer: &'a [u8],
    /// The current position of the lexer in `buffer`.
    pos: usize,
    out: Vec<Lexeme>,
    /// Explicit indent set in block scalar header, as an offset from the current minimum
    /// indent, so e.g. set to 1 from a header `|2+`. Set to -1 if not explicitly set.
    block_scalar_indent: i64,
    /// Block scalars that include a + (keep) chomping indicator in their header include
    /// trailing empty lines, which are otherwise excluded from the scalar's contents.
    block_scalar_keep: bool,
    /// Whether the map value indicator : can immediately follow this node within a flow context.
    flow_key: bool,
    /// Count of surrounding flow collection levels.
    flow_level: usize,
    /// Minimum level of indentation required for next lines to be parsed as a part of the
    /// current scalar value.
    indent_next: i64,
    /// Indentation level of the current line.
    indent_value: i64,
    /// Position of the next \n character, once looked up; `Some(None)` when there is none.
    line_end_pos: Option<Option<usize>>,
}

impl<'a> Lexer<'a> {
    fn at(&self, i: usize) -> Option<u8> {
        self.buffer.get(i).copied()
    }

    fn at_signed(&self, i: i64) -> Option<u8> {
        usize::try_from(i).ok().and_then(|i| self.at(i))
    }

    fn char_at(&self, n: usize) -> Option<u8> {
        self.at(self.pos + n)
    }

    /// `charAt(1)`, which is a UTF-16 unit on from the current one and not a byte.
    fn second_char(&self) -> Option<u8> {
        let rest = &self.buffer[self.pos..];
        let first = std::str::from_utf8(&rest[..rest.len().min(4)]);
        let first = first.unwrap_or_else(|error| std::str::from_utf8(&rest[..error.valid_up_to()]).unwrap_or_default());
        match first.chars().next() {
            Some(ch) if orrery_js::string::len(ch.encode_utf8(&mut [0; 4])) == 1 => self.char_at(ch.len_utf8()),
            // The other half of a surrogate pair
            Some(_) => Some(0xff),
            None => None,
        }
    }

    /// `buffer.indexOf(ch, from)`
    fn index_of(&self, ch: u8, from: usize) -> Option<usize> {
        let rest = self.buffer.get(from..)?;
        rest.iter().position(|c| *c == ch).map(|i| from + i)
    }

    fn at_line_end(&self) -> bool {
        let mut i = self.pos;
        while matches!(self.at(i), Some(b' ' | b'\t')) {
            i += 1;
        }
        match self.at(i) {
            None | Some(b'#' | b'\n') => true,
            Some(b'\r') => self.at(i + 1) == Some(b'\n'),
            _ => false,
        }
    }

    /// Where the scalar goes on in the line at `offset`, or `None` when it has ended.
    fn continue_scalar(&self, offset: usize) -> Option<usize> {
        let ch = self.at(offset);
        if self.indent_next > 0 {
            let mut indent = 0;
            while self.at(offset + indent) == Some(b' ') {
                indent += 1;
            }
            let ch = self.at(offset + indent);
            if ch == Some(b'\r') && self.at(offset + indent + 1) == Some(b'\n') {
                return Some(offset + indent + 1);
            }
            return (ch == Some(b'\n') || indent as i64 >= self.indent_next).then_some(offset + indent);
        }
        if matches!(ch, Some(b'-' | b'.')) {
            let dt = self.buffer.get(offset..offset + 3);
            if (dt == Some(b"---") || dt == Some(b"...")) && is_empty(self.at(offset + 3)) {
                return None;
            }
        }
        Some(offset)
    }

    fn get_line(&mut self) -> &'a [u8] {
        let cached = self.line_end_pos.filter(|end| end.is_none_or(|end| end >= self.pos));
        let end = cached.unwrap_or_else(|| self.index_of(b'\n', self.pos));
        self.line_end_pos = Some(end);
        let Some(mut end) = end else {
            return &self.buffer[self.pos..];
        };
        if end > 0 && self.buffer[end - 1] == b'\r' {
            end -= 1;
        }
        // As `substring` does, take the two ends in either order.
        &self.buffer[self.pos.min(end)..self.pos.max(end)]
    }

    fn starts_with(&self, text: &[u8]) -> bool {
        self.buffer[self.pos..].starts_with(text)
    }

    fn parse_stream(&mut self) -> State {
        let mut line = self.get_line();
        if line.starts_with(BOM) {
            self.push_count(BOM.len());
            line = &line[BOM.len()..];
        }
        if line.first() == Some(&b'%') {
            let mut dir_end = line.len();
            for cs in 1..line.len() {
                if line[cs] == b'#' && matches!(line[cs - 1], b' ' | b'\t') {
                    dir_end = cs - 1;
                    break;
                }
            }
            while dir_end > 0 && matches!(line[dir_end - 1], b' ' | b'\t') {
                dir_end -= 1;
            }
            let n = self.push_count(dir_end) + self.push_spaces(true);
            self.push_count(line.len().saturating_sub(n)); // possible comment
            // The package calls pushNewline here without running it: the next step takes the newline.
            return State::Stream;
        }
        if self.at_line_end() {
            let sp = self.push_spaces(true);
            self.push_count(line.len().saturating_sub(sp));
            self.push_newline();
            return State::Stream;
        }
        self.out.push(Lexeme::Document);
        self.parse_line_start()
    }

    fn parse_line_start(&mut self) -> State {
        if (self.starts_with(b"---") || self.starts_with(b"...")) && is_empty(self.char_at(3)) {
            let start = self.char_at(0) == Some(b'-');
            self.push_count(3);
            self.indent_value = 0;
            self.indent_next = 0;
            return if start { State::Doc } else { State::Stream };
        }
        self.indent_value = self.push_spaces(false) as i64;
        if self.indent_next > self.indent_value && !is_empty(self.second_char()) {
            self.indent_next = self.indent_value;
        }
        self.parse_block_start()
    }

    fn parse_block_start(&mut self) -> State {
        if matches!(self.char_at(0), Some(b'-' | b'?' | b':')) && is_empty(self.char_at(1)) {
            let n = self.push_count(1) + self.push_spaces(true);
            self.indent_next = self.indent_value + 1;
            self.indent_value += n as i64;
            return State::BlockStart;
        }
        State::Doc
    }

    fn parse_document(&mut self) -> State {
        self.push_spaces(true);
        let line = self.get_line();
        let mut n = self.push_indicators();
        match line.get(n) {
            None | Some(b'#') => {
                if n < line.len() {
                    self.push_count(line.len() - n);
                }
                self.push_newline();
                self.parse_line_start()
            }
            Some(b'{' | b'[') => {
                self.push_count(1);
                self.flow_key = false;
                self.flow_level = 1;
                State::Flow
            }
            Some(b'}' | b']') => {
                // this is an error
                self.push_count(1);
                State::Doc
            }
            Some(b'*') => {
                self.push_until(is_not_anchor_char);
                State::Doc
            }
            Some(b'"' | b'\'') => self.parse_quoted_scalar(),
            Some(b'|' | b'>') => {
                n += self.parse_block_scalar_header();
                n += self.push_spaces(true);
                self.push_count(line.len().saturating_sub(n));
                self.push_newline();
                self.parse_block_scalar()
            }
            _ => self.parse_plain_scalar(),
        }
    }

    fn parse_flow_collection(&mut self) -> State {
        let mut indent = -1;
        loop {
            let nl = self.push_newline();
            let mut sp = 0;
            if nl > 0 {
                sp = self.push_spaces(false);
                indent = sp as i64;
                self.indent_value = indent;
            }
            sp += self.push_spaces(true);
            if nl + sp == 0 {
                break;
            }
        }
        let line = self.get_line();
        if (indent != -1 && indent < self.indent_next && line.first() != Some(&b'#'))
            || (indent == 0 && (line.starts_with(b"---") || line.starts_with(b"...")) && is_empty(line.get(3).copied()))
        {
            // Allowing for the terminal ] or } at the same (rather than greater) indent level as
            // the initial [ or { is technically invalid, but failing here would be surprising to
            // users.
            let at_flow_end_marker =
                indent == self.indent_next - 1 && self.flow_level == 1 && matches!(line.first(), Some(b']' | b'}'));
            if !at_flow_end_marker {
                // this is an error
                self.flow_level = 0;
                self.out.push(Lexeme::FlowEnd);
                return self.parse_line_start();
            }
        }
        let mut n = 0;
        while line.get(n) == Some(&b',') {
            n += self.push_count(1);
            n += self.push_spaces(true);
            self.flow_key = false;
        }
        n += self.push_indicators();
        match line.get(n) {
            None => State::Flow,
            Some(b'#') => {
                self.push_count(line.len() - n);
                State::Flow
            }
            Some(b'{' | b'[') => {
                self.push_count(1);
                self.flow_key = false;
                self.flow_level += 1;
                State::Flow
            }
            Some(b'}' | b']') => {
                self.push_count(1);
                self.flow_key = true;
                self.flow_level -= 1;
                if self.flow_level > 0 { State::Flow } else { State::Doc }
            }
            Some(b'*') => {
                self.push_until(is_not_anchor_char);
                State::Flow
            }
            Some(b'"' | b'\'') => {
                self.flow_key = true;
                self.parse_quoted_scalar()
            }
            Some(b':') if self.flow_key || is_empty(self.char_at(1)) || self.char_at(1) == Some(b',') => {
                self.flow_key = false;
                self.push_count(1);
                self.push_spaces(true);
                State::Flow
            }
            _ => {
                self.flow_key = false;
                self.parse_plain_scalar()
            }
        }
    }

    fn after_scalar(&self) -> State {
        if self.flow_level > 0 { State::Flow } else { State::Doc }
    }

    fn parse_quoted_scalar(&mut self) -> State {
        let quote = self.char_at(0).unwrap_or(b'"');
        let mut end = self.index_of(quote, self.pos + 1);
        if quote == b'\'' {
            while let Some(e) = end
                && self.at(e + 1) == Some(b'\'')
            {
                end = self.index_of(b'\'', e + 2);
            }
        } else {
            // double-quote
            while let Some(e) = end {
                let escapes = self.buffer[..e].iter().rev().take_while(|c| **c == b'\\').count();
                if escapes % 2 == 0 {
                    break;
                }
                end = self.index_of(b'"', e + 1);
            }
        }
        // Only looking for newlines within the quotes
        let mut stop = end.map_or(self.buffer.len(), |e| e + 1);
        if let Some(e) = end {
            // The package searches the whole buffer each time. On one long line with many
            // quotes, that is quadratic.
            let newline = |from: usize| {
                let quoted = self.buffer.get(from..e)?;
                quoted.iter().position(|c| *c == b'\n').map(|i| from + i)
            };
            let mut nl = newline(self.pos);
            while let Some(at) = nl {
                let Some(cs) = self.continue_scalar(at + 1) else { break };
                nl = newline(cs);
            }
            if let Some(nl) = nl {
                // this is an error caused by an unexpected unindent
                stop = if self.at_signed(nl as i64 - 1) == Some(b'\r') {
                    nl - 1
                } else {
                    nl
                };
            }
        }
        self.push_to_index(stop, false);
        self.after_scalar()
    }

    fn parse_block_scalar_header(&mut self) -> usize {
        self.block_scalar_indent = -1;
        self.block_scalar_keep = false;
        let mut i = self.pos;
        loop {
            i += 1;
            match self.at(i) {
                Some(b'+') => self.block_scalar_keep = true,
                Some(ch @ b'1'..=b'9') => self.block_scalar_indent = i64::from(ch - b'0') - 1,
                Some(b'-') => {}
                _ => break,
            }
        }
        self.push_until(|ch| is_empty(ch) || ch == Some(b'#'))
    }

    fn parse_block_scalar(&mut self) -> State {
        let mut nl = self.pos as i64 - 1; // may be -1 if this.pos === 0
        let mut indent: i64 = 0;
        let mut i = self.pos;
        while let Some(ch) = self.at(i) {
            match ch {
                b' ' => indent += 1,
                b'\n' => {
                    nl = i as i64;
                    indent = 0;
                }
                b'\r' if self.at(i + 1) == Some(b'\n') => {}
                _ => break,
            }
            i += 1;
        }
        if indent >= self.indent_next {
            if self.block_scalar_indent == -1 {
                self.indent_next = indent;
            } else {
                self.indent_next = self.block_scalar_indent + if self.indent_next == 0 { 1 } else { self.indent_next };
            }
            while let Some(cs) = self.continue_scalar((nl + 1) as usize) {
                match self.index_of(b'\n', cs) {
                    Some(next) => nl = next as i64,
                    None => {
                        nl = self.buffer.len() as i64;
                        break;
                    }
                }
            }
        }
        // Trailing insufficiently indented tabs are invalid.
        // To catch that during parsing, we include them in the block scalar value.
        let mut i = nl + 1;
        while self.at_signed(i) == Some(b' ') {
            i += 1;
        }
        if self.at_signed(i) == Some(b'\t') {
            while matches!(self.at_signed(i), Some(b'\t' | b' ' | b'\r' | b'\n')) {
                i += 1;
            }
            nl = i - 1;
        } else if !self.block_scalar_keep {
            loop {
                let mut i = nl - 1;
                if self.at_signed(i) == Some(b'\r') {
                    i -= 1;
                }
                let last_char = i; // Drop the line if last char not more indented
                while self.at_signed(i) == Some(b' ') {
                    i -= 1;
                }
                if self.at_signed(i) == Some(b'\n') && i >= self.pos as i64 && i + 1 + indent > last_char {
                    nl = i;
                } else {
                    break;
                }
            }
        }
        self.out.push(Lexeme::Scalar);
        self.push_to_index((nl + 1) as usize, true);
        self.parse_line_start()
    }

    fn parse_plain_scalar(&mut self) -> State {
        let in_flow = self.flow_level > 0;
        let mut stop = self.pos;
        let mut i = self.pos;
        while let Some(ch) = self.at(i) {
            if ch == b':' {
                let next = self.at(i + 1);
                if is_empty(next) || (in_flow && is_flow_indicator(next)) {
                    break;
                }
                stop = i + 1;
            } else if is_empty(Some(ch)) {
                let mut newline = ch == b'\n';
                if ch == b'\r' {
                    if self.at(i + 1) == Some(b'\n') {
                        i += 1;
                        newline = true;
                    } else {
                        stop = i + 1;
                    }
                }
                let next = self.at(i + 1);
                if next == Some(b'#') || (in_flow && is_flow_indicator(next)) {
                    break;
                }
                if newline {
                    let Some(cs) = self.continue_scalar(i + 1) else { break };
                    i = i.max(cs.saturating_sub(2)); // to advance, but still account for ' #'
                }
            } else {
                if in_flow && is_flow_indicator(Some(ch)) {
                    break;
                }
                stop = i + 1;
            }
            i += 1;
        }
        self.out.push(Lexeme::Scalar);
        self.push_to_index(stop, true);
        self.after_scalar()
    }

    fn push_count(&mut self, n: usize) -> usize {
        if n > 0 {
            let n = n.min(self.buffer.len() - self.pos);
            self.out.push(Lexeme::Text(n));
            self.pos += n;
        }
        n
    }

    fn push_to_index(&mut self, i: usize, allow_empty: bool) -> usize {
        let n = i.min(self.buffer.len()).saturating_sub(self.pos);
        if n > 0 || allow_empty {
            self.out.push(Lexeme::Text(n));
            self.pos += n;
        }
        n
    }

    fn push_indicators(&mut self) -> usize {
        let mut n = 0;
        loop {
            match self.char_at(0) {
                Some(b'!') => {
                    n += self.push_tag();
                    n += self.push_spaces(true);
                }
                Some(b'&') => {
                    n += self.push_until(is_not_anchor_char);
                    n += self.push_spaces(true);
                }
                // '-' is an error, '?' is an error outside flow collections
                Some(b'-' | b'?' | b':') => {
                    let in_flow = self.flow_level > 0;
                    let ch1 = self.char_at(1);
                    if !(is_empty(ch1) || (in_flow && is_flow_indicator(ch1))) {
                        break;
                    }
                    if !in_flow {
                        self.indent_next = self.indent_value + 1;
                    } else {
                        self.flow_key = false;
                    }
                    n += self.push_count(1);
                    n += self.push_spaces(true);
                }
                _ => break,
            }
        }
        n
    }

    fn push_tag(&mut self) -> usize {
        if self.char_at(1) == Some(b'<') {
            let mut i = self.pos + 2;
            while !is_empty(self.at(i)) && self.at(i) != Some(b'>') {
                i += 1;
            }
            let i = if self.at(i) == Some(b'>') { i + 1 } else { i };
            return self.push_to_index(i, false);
        }
        let mut i = self.pos + 1;
        while let Some(ch) = self.at(i) {
            if is_tag_char(ch) {
                i += 1;
            } else if ch == b'%'
                && self.at(i + 1).is_some_and(|c| c.is_ascii_hexdigit())
                && self.at(i + 2).is_some_and(|c| c.is_ascii_hexdigit())
            {
                i += 3;
            } else {
                break;
            }
        }
        self.push_to_index(i, false)
    }

    fn push_newline(&mut self) -> usize {
        match self.char_at(0) {
            Some(b'\n') => self.push_count(1),
            Some(b'\r') if self.char_at(1) == Some(b'\n') => self.push_count(2),
            _ => 0,
        }
    }

    fn push_spaces(&mut self, allow_tabs: bool) -> usize {
        let n = self.buffer[self.pos..]
            .iter()
            .take_while(|ch| **ch == b' ' || (allow_tabs && **ch == b'\t'))
            .count();
        self.push_count(n)
    }

    fn push_until(&mut self, test: impl Fn(Option<u8>) -> bool) -> usize {
        let mut i = self.pos;
        while !test(self.at(i)) {
            i += 1;
        }
        self.push_to_index(i, false)
    }
}
