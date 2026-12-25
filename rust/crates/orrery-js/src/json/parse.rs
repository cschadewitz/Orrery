use super::{Map, SyntaxError, Value, number, order_index_keys};
use crate::string::{self, SURROGATE_BASE};

/// How deep arrays and objects may nest. V8 has no limit; a value nested deeper than this could not be
/// dropped or walked on a small stack.
pub const MAX_DEPTH: usize = 1_000;

/// The value, and whether every number in it fits a double.
pub(super) fn parse(text: &str) -> Result<(Value, bool), SyntaxError> {
    let mut parser = Parser {
        text,
        bytes: text.as_bytes(),
        at: 0,
        depth: 0,
        finite: true,
    };
    parser.space();
    let value = parser.value()?;
    parser.space();
    if parser.at < parser.bytes.len() {
        let error = parser.positioned("Unexpected non-whitespace character after", parser.at);
        return Err(SyntaxError::new(error.message.replacen(" in JSON", " JSON", 1)));
    }
    Ok((value, parser.finite))
}

struct Parser<'a> {
    text: &'a str,
    bytes: &'a [u8],
    at: usize,
    depth: usize,
    finite: bool,
}

impl Parser<'_> {
    fn space(&mut self) {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.bytes.get(self.at) {
            self.at += 1;
        }
    }

    fn value(&mut self) -> Result<Value, SyntaxError> {
        match self.bytes.get(self.at) {
            Some(b'"') => Ok(Value::String(self.string()?)),
            Some(b'{') => self.nested(Self::object),
            Some(b'[') => self.nested(Self::array),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(b't') => self.word("true", Value::Bool(true)),
            Some(b'f') => self.word("false", Value::Bool(false)),
            Some(b'n') => self.word("null", Value::Null),
            _ => Err(self.unexpected(self.at)),
        }
    }

    fn nested(&mut self, read: fn(&mut Self) -> Result<Value, SyntaxError>) -> Result<Value, SyntaxError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(self.positioned("Nesting too deep", self.at));
        }
        self.at += 1;
        self.space();
        let value = read(self);
        self.depth -= 1;
        value
    }

    fn array(&mut self) -> Result<Value, SyntaxError> {
        let mut items = Vec::new();
        if self.bytes.get(self.at) == Some(&b']') {
            self.at += 1;
            return Ok(Value::Array(items));
        }
        loop {
            self.space();
            items.push(self.value()?);
            self.space();
            match self.bytes.get(self.at) {
                Some(b',') => self.at += 1,
                Some(b']') => {
                    self.at += 1;
                    return Ok(Value::Array(items));
                }
                _ => return Err(self.positioned("Expected ',' or ']' after array element", self.at)),
            }
        }
    }

    fn object(&mut self) -> Result<Value, SyntaxError> {
        let mut map = Map::new();
        let mut indexed = false;
        match self.bytes.get(self.at) {
            Some(b'}') => {
                self.at += 1;
                return Ok(Value::Object(map));
            }
            Some(b'"') => {}
            _ => return Err(self.positioned("Expected property name or '}'", self.at)),
        }
        loop {
            self.space();
            if self.bytes.get(self.at) != Some(&b'"') {
                return Err(self.positioned("Expected double-quoted property name", self.at));
            }
            let key = self.string()?;
            self.space();
            if self.bytes.get(self.at) != Some(&b':') {
                return Err(self.positioned("Expected ':' after property name", self.at));
            }
            self.at += 1;
            self.space();
            let value = self.value()?;
            indexed |= super::array_index(&key).is_some();
            // A repeated key keeps its first place and takes the last value.
            map.insert(key, value);
            self.space();
            match self.bytes.get(self.at) {
                Some(b',') => self.at += 1,
                Some(b'}') => {
                    self.at += 1;
                    if indexed {
                        order_index_keys(&mut map);
                    }
                    return Ok(Value::Object(map));
                }
                _ => return Err(self.positioned("Expected ',' or '}' after property value", self.at)),
            }
        }
    }

    fn word(&mut self, word: &str, value: Value) -> Result<Value, SyntaxError> {
        for (offset, expected) in word.bytes().enumerate() {
            if self.bytes.get(self.at + offset) != Some(&expected) {
                return Err(self.unexpected(self.at + offset));
            }
        }
        self.at += word.len();
        Ok(value)
    }

    fn number(&mut self) -> Result<Value, SyntaxError> {
        let start = self.at;
        if self.bytes[self.at] == b'-' {
            self.at += 1;
            if !self.digit() {
                return Err(self.positioned("No number after minus sign", self.at));
            }
        }
        if self.bytes[self.at] == b'0' {
            self.at += 1;
            if self.digit() {
                return Err(self.positioned("Unexpected number", self.at));
            }
        } else {
            self.digits();
        }
        let mut whole = true;
        if self.bytes.get(self.at) == Some(&b'.') {
            whole = false;
            self.at += 1;
            if !self.digit() {
                return Err(self.positioned("Unterminated fractional number", self.at));
            }
            self.digits();
        }
        if let Some(b'e' | b'E') = self.bytes.get(self.at) {
            whole = false;
            self.at += 1;
            if let Some(b'+' | b'-') = self.bytes.get(self.at) {
                self.at += 1;
            }
            if !self.digit() {
                return Err(self.positioned("Exponent part is missing a number", self.at));
            }
            self.digits();
        }
        let text = &self.text[start..self.at];
        if whole
            && text.len() <= 15
            && let Ok(n) = text.parse::<i64>()
        {
            return Ok(Value::from(n));
        }
        let value = text.parse::<f64>().map_or(Value::Null, number);
        self.finite &= !value.is_null();
        Ok(value)
    }

    fn digit(&self) -> bool {
        matches!(self.bytes.get(self.at), Some(b'0'..=b'9'))
    }

    fn digits(&mut self) {
        while self.digit() {
            self.at += 1;
        }
    }

    fn string(&mut self) -> Result<String, SyntaxError> {
        self.at += 1;
        let mut start = self.at;
        let mut out = String::new();
        loop {
            match self.bytes.get(self.at) {
                Some(b'"') => {
                    out.push_str(&self.text[start..self.at]);
                    self.at += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    out.push_str(&self.text[start..self.at]);
                    self.escape(&mut out)?;
                    start = self.at;
                }
                Some(0..=0x1f) => {
                    return Err(self.positioned("Bad control character in string literal", self.at));
                }
                Some(_) => self.at += 1,
                None => return Err(self.positioned("Unterminated string", self.at)),
            }
        }
    }

    fn escape(&mut self, out: &mut String) -> Result<(), SyntaxError> {
        self.at += 1;
        let char = match self.bytes.get(self.at) {
            Some(b'"') => '"',
            Some(b'\\') => '\\',
            Some(b'/') => '/',
            Some(b'b') => '\u{8}',
            Some(b'f') => '\u{c}',
            Some(b'n') => '\n',
            Some(b'r') => '\r',
            Some(b't') => '\t',
            Some(b'u') => {
                self.at += 1;
                let unit = self.hex4()?;
                // A pair may be written as an escape followed by the other half's escape.
                if (0xd800..0xdc00).contains(&unit)
                    && self.bytes.get(self.at) == Some(&b'\\')
                    && self.bytes.get(self.at + 1) == Some(&b'u')
                    && let Some(low) = self.peek_hex4(self.at + 2)
                    && (0xdc00..0xe000).contains(&low)
                {
                    self.at += 6;
                    out.push(string::from_pair(unit, low));
                } else {
                    push_unit(out, unit);
                }
                return Ok(());
            }
            None => return Err(self.unexpected(self.at)),
            Some(_) if self.text[self.at..].starts_with(|char| u32::from(char) > 0xff) => {
                return Err(self.unexpected(self.at));
            }
            Some(_) => return Err(self.positioned("Bad escaped character", self.at)),
        };
        self.at += 1;
        out.push(char);
        Ok(())
    }

    fn peek_hex4(&self, at: usize) -> Option<u32> {
        let digits = self.bytes.get(at..at + 4)?;
        digits
            .iter()
            .try_fold(0, |unit, digit| Some(unit * 16 + (*digit as char).to_digit(16)?))
    }

    fn hex4(&mut self) -> Result<u32, SyntaxError> {
        let mut unit = 0;
        for _ in 0..4 {
            match self.bytes.get(self.at).and_then(|digit| (*digit as char).to_digit(16)) {
                Some(digit) => unit = unit * 16 + digit,
                None => return Err(self.positioned("Bad Unicode escape", self.at)),
            }
            self.at += 1;
        }
        Ok(unit)
    }

    fn positioned(&self, message: &str, at: usize) -> SyntaxError {
        let before = &self.text[..self.boundary(at)];
        let position = string::len(before);
        let (mut line, mut column) = (1, 1);
        let mut chars = before.chars().peekable();
        while let Some(char) = chars.next() {
            if char == '\r' && chars.peek() == Some(&'\n') {
                continue;
            }
            if char == '\n' || char == '\r' {
                line += 1;
                column = 1;
            } else {
                column += string::char_len(char);
            }
        }
        SyntaxError::new(format!(
            "{message} in JSON at position {position} (line {line} column {column})"
        ))
    }

    fn boundary(&self, mut at: usize) -> usize {
        at = at.min(self.text.len());
        while !self.text.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    fn unexpected(&self, at: usize) -> SyntaxError {
        const CONTEXT: usize = 10;
        let at = self.boundary(at);
        let Some(token) = self.text[at..].chars().next() else {
            return SyntaxError::new("Unexpected end of JSON input");
        };
        match token {
            '0'..='9' | '-' => return self.positioned("Unexpected number", at),
            '"' => return self.positioned("Unexpected string", at),
            _ => {}
        }
        if matches!(self.text, "undefined" | "NaN" | "Infinity" | "[object Object]") {
            return SyntaxError::new(format!("\"{}\" is not valid JSON", self.text));
        }
        let position = string::len(&self.text[..at]);
        let length = string::len(self.text);
        // V8 names one UTF-16 unit, so a character outside the BMP shows as its first half.
        let token = string::slice(&self.text[at..], 0, Some(1));
        let context = |from: usize, to: usize| string::slice(self.text, from as isize, Some(to as isize));
        SyntaxError::new(if length <= CONTEXT * 2 {
            format!("Unexpected token '{token}', \"{}\" is not valid JSON", self.text)
        } else if position < CONTEXT {
            format!(
                "Unexpected token '{token}', \"{}\"... is not valid JSON",
                context(0, position + CONTEXT)
            )
        } else if position < length - CONTEXT {
            let context = context(position - CONTEXT, position + CONTEXT);
            format!("Unexpected token '{token}', ...\"{context}\"... is not valid JSON")
        } else {
            format!(
                "Unexpected token '{token}', ...\"{}\" is not valid JSON",
                context(position - CONTEXT, length)
            )
        })
    }
}

/// Appends one UTF-16 unit, joining it to a high surrogate that is already there.
fn push_unit(out: &mut String, unit: u32) {
    if (0xdc00..0xe000).contains(&unit)
        && let Some(high) = out.chars().next_back().and_then(string::as_surrogate)
        && high < 0xdc00
    {
        out.pop();
        out.push(string::from_pair(high, unit));
        return;
    }
    let code = if (0xd800..0xe000).contains(&unit) {
        SURROGATE_BASE + (unit - 0xd800)
    } else {
        unit
    };
    out.push(char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER));
}
