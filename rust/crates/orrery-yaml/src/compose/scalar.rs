//! The text of a scalar, after quotes, folding and indentation are taken off
//! (`resolve-block-scalar.js`, `resolve-flow-scalar.js`).

use super::Ctx;
use super::props::resolve_end;
use crate::error::{ErrorCode, ErrorPos};
use crate::nodes::{Range, ScalarType};
use crate::parse::cst::{Prop, Token, TokenType, slice};
use orrery_js::string::{from_units, join_halves};
use std::borrow::Cow;

pub(super) struct Text {
    pub value: String,
    pub style: Option<ScalarType>,
    pub comment: Option<String>,
    pub range: Range,
}

struct Header {
    folded: bool,
    indent: usize,
    chomp: Option<char>,
    comment: Option<String>,
    len: usize,
}

fn blank(c: char) -> bool {
    matches!(c, ' ' | '\t')
}

/// Lines split up as `(indent, content)`.
fn split_lines(source: &str) -> Vec<(&str, &str)> {
    source
        .split('\n')
        .map(|line| line.split_at(line.len() - line.trim_start_matches(' ').len()))
        .collect()
}

impl Ctx<'_> {
    pub(super) fn resolve_block_scalar(&mut self, token: &Token) -> Text {
        let cst = self.cst;
        let Token::BlockScalar {
            offset: start,
            indent,
            props,
            source,
        } = token
        else {
            return Text {
                value: String::new(),
                style: None,
                comment: None,
                range: [0; 3],
            };
        };
        let start = *start;
        let source = slice(&cst.text, source.0, source.1);
        let Some(header) = self.parse_block_scalar_header(start, props) else {
            return Text {
                value: String::new(),
                style: None,
                comment: None,
                range: [start; 3],
            };
        };
        let style = Some(if header.folded {
            ScalarType::BlockFolded
        } else {
            ScalarType::BlockLiteral
        });
        let lines = if source.is_empty() {
            Vec::new()
        } else {
            split_lines(source)
        };
        let end = start + header.len + source.len();
        let range = [start, end, end];
        // determine the end of content & start of chomping
        let is_empty = |content: &str| content.is_empty() || content == "\r";
        let mut chomp_start = lines
            .iter()
            .rposition(|(_, content)| !is_empty(content))
            .map_or(0, |last| last + 1);
        // shortcut for empty contents
        if chomp_start == 0 {
            let value = if header.chomp == Some('+') && !lines.is_empty() {
                "\n".repeat((lines.len() - 1).max(1))
            } else {
                String::new()
            };
            return Text {
                value,
                style,
                comment: header.comment,
                range,
            };
        }
        // find the indentation level to trim from start
        let mut trim_indent = indent + header.indent;
        let mut offset = start + header.len;
        let mut content_start = 0;
        for (i, (indent, content)) in lines[..chomp_start].iter().enumerate() {
            if is_empty(content) {
                if header.indent == 0 && indent.len() > trim_indent {
                    trim_indent = indent.len();
                }
            } else {
                if indent.len() < trim_indent {
                    self.error(
                        ErrorPos::at(offset + indent.len()),
                        ErrorCode::MissingChar,
                        "Block scalars with more-indented leading empty lines must use an explicit indentation indicator",
                    );
                }
                if header.indent == 0 {
                    trim_indent = indent.len();
                }
                content_start = i;
                if trim_indent == 0 && !self.at_root {
                    self.error(
                        ErrorPos::at(offset),
                        ErrorCode::BadIndent,
                        "Block scalar values in collections must be indented",
                    );
                }
                break;
            }
            offset += indent.len() + content.len() + 1;
        }
        // include trailing more-indented empty lines in content
        if let Some(last) = lines[chomp_start..]
            .iter()
            .rposition(|(indent, _)| indent.len() > trim_indent)
        {
            chomp_start += last + 1;
        }
        let beyond = |indent: &str| " ".repeat(indent.len().saturating_sub(trim_indent));
        let mut value = String::with_capacity(source.len());
        let mut sep = "";
        let mut prev_more_indented = false;
        // leading whitespace is kept intact
        for (indent, _) in &lines[..content_start] {
            value.push_str(&beyond(indent));
            value.push('\n');
        }
        for (indent, content) in &lines[content_start..chomp_start] {
            let (mut indent, mut content) = (*indent, *content);
            offset += indent.len() + content.len() + 1;
            let crlf = content.ends_with('\r');
            if crlf {
                content = &content[..content.len() - 1];
            }
            if !content.is_empty() && indent.len() < trim_indent {
                let line = if header.indent > 0 {
                    "explicit indentation indicator"
                } else {
                    "first line"
                };
                self.error(
                    ErrorPos::at(offset - content.len() - if crlf { 2 } else { 1 }),
                    ErrorCode::BadIndent,
                    format!("Block scalar lines must not be less indented than their {line}"),
                );
                indent = "";
            }
            if !header.folded {
                value.push_str(sep);
                value.push_str(&beyond(indent));
                value.push_str(content);
                sep = "\n";
            } else if indent.len() > trim_indent || content.starts_with('\t') {
                // more-indented content within a folded block
                if sep == " " {
                    sep = "\n";
                } else if !prev_more_indented && sep == "\n" {
                    sep = "\n\n";
                }
                value.push_str(sep);
                value.push_str(&beyond(indent));
                value.push_str(content);
                sep = "\n";
                prev_more_indented = true;
            } else if content.is_empty() {
                // empty line
                if sep == "\n" {
                    value.push('\n');
                } else {
                    sep = "\n";
                }
            } else {
                value.push_str(sep);
                value.push_str(content);
                sep = " ";
                prev_more_indented = false;
            }
        }
        match header.chomp {
            Some('-') => {}
            Some(_) => {
                for (indent, _) in &lines[chomp_start..] {
                    value.push('\n');
                    value.push_str(&beyond(indent));
                }
                if !value.ends_with('\n') {
                    value.push('\n');
                }
            }
            None => value.push('\n'),
        }
        Text {
            value,
            style,
            comment: header.comment,
            range,
        }
    }

    fn parse_block_scalar_header(&mut self, offset: usize, props: &[Prop]) -> Option<Header> {
        let cst = self.cst;
        let (first, rest) = props.split_first()?;
        let source = match first {
            Prop::Source(token) if token.kind == TokenType::BlockScalarHeader => token.source(&cst.text),
            first => {
                let pos = match first {
                    Prop::Source(token) => token.pos(),
                    Prop::Error(id) => super::token_pos(self.cst, &cst.tokens[*id]),
                };
                self.error(pos, ErrorCode::Impossible, "Block scalar header not found");
                return None;
            }
        };
        let mut header = Header {
            folded: source.starts_with('>'),
            indent: 0,
            chomp: None,
            comment: None,
            len: source.len(),
        };
        let mut error = None;
        for (i, c) in source.char_indices().skip(1) {
            if header.chomp.is_none() && matches!(c, '-' | '+') {
                header.chomp = Some(c);
            } else {
                match c.to_digit(10).filter(|n| *n > 0) {
                    Some(n) if header.indent == 0 => header.indent = n as usize,
                    _ => {
                        error.get_or_insert(offset + i);
                    }
                }
            }
        }
        if let Some(error) = error {
            self.error(
                ErrorPos::at(error),
                ErrorCode::UnexpectedToken,
                format!("Block scalar header includes extra characters: {source}"),
            );
        }
        let mut has_space = false;
        for prop in rest {
            match prop {
                Prop::Source(token) => {
                    match token.kind {
                        TokenType::Space => has_space = true,
                        TokenType::Newline => {}
                        TokenType::Comment => {
                            if !has_space {
                                self.error(
                                    token.pos(),
                                    ErrorCode::MissingChar,
                                    "Comments must be separated from other tokens by white space characters",
                                );
                            }
                            header.comment = Some(token.source(&cst.text)[1..].to_owned()).filter(|c| !c.is_empty());
                        }
                        kind => self.error(
                            token.pos(),
                            ErrorCode::UnexpectedToken,
                            format!("Unexpected token in block scalar header: {}", kind.as_str()),
                        ),
                    }
                    header.len += token.len;
                }
                Prop::Error(id) => {
                    if let token @ Token::Error { message, source } = &cst.tokens[*id] {
                        self.error(
                            super::token_pos(self.cst, token),
                            ErrorCode::UnexpectedToken,
                            message.clone(),
                        );
                        header.len += source.len;
                    }
                }
            }
        }
        Some(header)
    }

    pub(super) fn resolve_flow_scalar(&mut self, token: &Token) -> Text {
        let Token::FlowScalar { source: token, end } = token else {
            return Text {
                value: String::new(),
                style: None,
                comment: None,
                range: [0; 3],
            };
        };
        let cst = self.cst;
        let source = token.source(&cst.text);
        let mut errors: Vec<(usize, ErrorCode, String)> = Vec::new();
        let (style, value) = match token.kind {
            TokenType::SingleQuotedScalar => (ScalarType::QuoteSingle, single_quoted_value(source, &mut errors)),
            TokenType::DoubleQuotedScalar => (ScalarType::QuoteDouble, double_quoted_value(source, &mut errors)),
            _ => (ScalarType::Plain, plain_value(source, &mut errors)),
        };
        for (relative, code, message) in errors {
            self.error(ErrorPos::at(token.offset + relative), code, message);
        }
        let (comment, offset) = resolve_end(self, end.as_deref().unwrap_or(&[]), token.end(), true);
        Text {
            value,
            style: Some(style),
            comment,
            range: [token.offset, token.end(), offset],
        }
    }
}

type Errors = Vec<(usize, ErrorCode, String)>;

fn plain_value(source: &str, errors: &mut Errors) -> String {
    let bad_char = match source.as_bytes().first() {
        Some(b'\t') => "a tab character",
        Some(b',') => "flow indicator character ,",
        Some(b'%') => "directive indicator character %",
        Some(b'|') => "block scalar indicator |",
        Some(b'>') => "block scalar indicator >",
        Some(b'@') => "reserved character @",
        Some(b'`') => "reserved character `",
        _ => "",
    };
    if !bad_char.is_empty() {
        errors.push((
            0,
            ErrorCode::BadScalarStart,
            format!("Plain value cannot start with {bad_char}"),
        ));
    }
    unfold_lines(source)
}

/// The text with its last character as two, when JavaScript counts it as two. The package takes the
/// closing quote off by position, so where it is missing half a character goes.
fn with_split_end(source: &str) -> Cow<'_, str> {
    match source.chars().next_back() {
        Some(last) if last.len_utf16() == 2 && orrery_js::string::len(source) > 1 => {
            let mut pair = [0; 2];
            last.encode_utf16(&mut pair);
            let halves = from_units(&pair[..1]) + &from_units(&pair[1..]);
            format!("{}{halves}", &source[..source.len() - last.len_utf8()]).into()
        }
        _ => source.into(),
    }
}

/// `source.slice(1, -1)`
fn without_quotes(source: &str) -> &str {
    let mut inner = source[1..].chars();
    inner.next_back();
    inner.as_str()
}

fn single_quoted_value(source: &str, errors: &mut Errors) -> String {
    if !source.ends_with('\'') || source.len() == 1 {
        errors.push((
            source.len(),
            ErrorCode::MissingChar,
            "Missing closing 'quote".to_owned(),
        ));
    }
    unfold_lines(without_quotes(&with_split_end(source))).replace("''", "'")
}

fn unfold_lines(source: &str) -> String {
    let Some((first, mut rest)) = source.split_once('\n') else {
        return source.to_owned();
    };
    let without_cr = |line: &str| line.strip_suffix('\r').unwrap_or(line).len();
    let mut res = first[..without_cr(first)].trim_end_matches(blank).to_owned();
    let mut sep = " ";
    while let Some((line, after)) = rest.split_once('\n') {
        let line = line[..without_cr(line)].trim_matches(blank);
        if line.is_empty() {
            if sep == "\n" {
                res.push('\n');
            } else {
                sep = "\n";
            }
        } else {
            res.push_str(sep);
            res.push_str(line);
            sep = " ";
        }
        rest = after;
    }
    res.push_str(sep);
    res.push_str(rest.trim_start_matches(blank));
    res
}

fn escape_code(c: char) -> Option<char> {
    Some(match c {
        '0' => '\0',       // null character
        'a' => '\x07',     // bell character
        'b' => '\x08',     // backspace
        'e' => '\x1b',     // escape character
        'f' => '\x0c',     // form feed
        'n' => '\n',       // line feed
        'r' => '\r',       // carriage return
        't' => '\t',       // horizontal tab
        'v' => '\x0b',     // vertical tab
        'N' => '\u{85}',   // Unicode next line
        '_' => '\u{a0}',   // Unicode non-breaking space
        'L' => '\u{2028}', // Unicode line separator
        'P' => '\u{2029}', // Unicode paragraph separator
        ' ' | '"' | '/' | '\\' | '\t' => c,
        _ => return None,
    })
}

fn double_quoted_value(original: &str, errors: &mut Errors) -> String {
    let source = &*with_split_end(original);
    let bytes = source.as_bytes();
    // Where the last character starts: that is the closing quote.
    let last = source.len() - source.chars().next_back().map_or(0, char::len_utf8);
    let at = |i: usize| bytes.get(i).copied();
    let is_blank = |b: Option<u8>| matches!(b, Some(b' ' | b'\t'));
    let mut res = String::with_capacity(source.len());
    let mut i = 1;
    while i < last {
        let Some(ch) = source[i..].chars().next() else { break };
        match ch {
            '\r' if at(i + 1) == Some(b'\n') => i += 1,
            '\n' => {
                // Fold a single newline into a space, multiple newlines to N - 1 newlines.
                let mut lines = 0;
                while let Some(b @ (b' ' | b'\t' | b'\n' | b'\r')) = at(i + 1) {
                    if b == b'\r' && at(i + 2) != Some(b'\n') {
                        break;
                    }
                    lines += usize::from(b == b'\n');
                    i += 1;
                }
                res.push_str(&if lines == 0 { " ".to_owned() } else { "\n".repeat(lines) });
                i += 1;
            }
            '\\' => {
                i += 1;
                let next = source[i..].chars().next();
                if let Some(code) = next.and_then(escape_code) {
                    res.push(code);
                    i += 1;
                } else if next == Some('\n') || (next == Some('\r') && at(i + 1) == Some(b'\n')) {
                    // skip escaped newlines, but still trim the following line
                    i += if next == Some('\n') { 1 } else { 2 };
                    while is_blank(at(i)) {
                        i += 1;
                    }
                } else if let Some(kind @ ('x' | 'u' | 'U')) = next {
                    let length = match kind {
                        'x' => 2,
                        'u' => 4,
                        _ => 8,
                    };
                    let digits = source.get(i + 1..i + 1 + length).unwrap_or("");
                    let code = (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_hexdigit()))
                        .then(|| u32::from_str_radix(digits, 16).ok())
                        .flatten();
                    if let Some(c) = code.and_then(from_code_point) {
                        res.push(c);
                        i += 1 + length;
                    } else {
                        // This many units are passed over; a character cut in two still gives its other half.
                        let count = length + 2;
                        let start = i - 1;
                        let mut taken = 0;
                        i = start;
                        for c in source[start..].chars() {
                            if taken >= count {
                                break;
                            }
                            taken += orrery_js::string::len(c.encode_utf8(&mut [0; 4]));
                            i += c.len_utf8();
                        }
                        let raw = orrery_js::string::slice(&source[start..i], 0, Some(count as isize));
                        errors.push((start, ErrorCode::BadDqEscape, format!("Invalid escape sequence {raw}")));
                        res.push_str(&source[start..i]);
                    }
                } else {
                    let raw = orrery_js::string::slice(&source[i - 1..], 0, Some(2));
                    errors.push((i - 1, ErrorCode::BadDqEscape, format!("Invalid escape sequence {raw}")));
                    res.push('\\');
                    if let Some(next) = next {
                        res.push(next);
                        i += next.len_utf8();
                    }
                }
            }
            ' ' | '\t' => {
                // trim trailing whitespace
                let start = i;
                while is_blank(at(i + 1)) {
                    i += 1;
                }
                let next = at(i + 1);
                if next != Some(b'\n') && !(next == Some(b'\r') && at(i + 2) == Some(b'\n')) {
                    res.push_str(&source[start..=i]);
                }
                i += 1;
            }
            ch => {
                res.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    if !original.ends_with('"') || original.len() == 1 {
        errors.push((
            original.len(),
            ErrorCode::MissingChar,
            "Missing closing \"quote".to_owned(),
        ));
    }
    join_halves(res)
}

/// `String.fromCodePoint(code)`; `None` where it throws.
fn from_code_point(code: u32) -> Option<char> {
    match code {
        0xd800..=0xdfff => from_units(&[code as u16]).chars().next(),
        code => char::from_u32(code),
    }
}
