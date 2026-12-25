//! `stringify/stringifyString.js`

use super::comment::stringify_comment;
use super::fold::{Folded, Mode, fold_flow_lines};
use super::{Ctx, Flags, INDENT_STEP};
use crate::js::is_line_terminator;
use crate::nodes::ScalarType;
use crate::schema::ScalarView;
use crate::value::Value;
use orrery_js::json::quote;
use orrery_js::string::{is_well_formed, len};

// Also checks for lines starting with %, as parsing the output as YAML 1.1 will
// presume that's starting a new document.
fn contains_document_marker(text: &str) -> bool {
    text.split(is_line_terminator)
        .any(|line| line.starts_with('%') || line.starts_with("---") || line.starts_with("..."))
}

fn line_length_over_limit(text: &str, line_width: usize, indent_len: usize) -> bool {
    line_width > 0 && text.split('\n').any(|line| len(line) + indent_len > line_width)
}

/// `text.replace(/\n+/g, ...)`: puts `after` behind each run of line breaks.
fn after_newlines(text: &str, after: &str) -> String {
    let mut out = String::with_capacity(text.len() + after.len());
    let mut in_run = false;
    for c in text.chars() {
        if in_run && c != '\n' {
            out.push_str(after);
        }
        in_run = c == '\n';
        out.push(c);
    }
    if in_run {
        out.push_str(after);
    }
    out
}

/// Text that a plain scalar cannot have:
/// - `-` or `?`
/// - start with an indicator character (except `[?:-]`) or `/[?-] /`
/// - `\n `, `: ` or ` \n` anywhere
/// - `#` not preceded by a non-space char
/// - end with ` ` or `:`
fn needs_quotes(text: &str) -> bool {
    let bytes = text.as_bytes();
    let starts_badly = matches!(
        bytes,
        [b'?' | b'-'] | [b'?' | b'-', b' ' | b'\t', ..] | [b'\n' | b'\t' | b' ', ..] | [b',' | b'[' | b']', ..]
    ) || bytes.first().is_some_and(|first| b"{}#&*!|>'\"%@`".contains(first));
    starts_badly
        || matches!(bytes.last(), Some(b'\n' | b'\t' | b' ' | b':'))
        || bytes.windows(2).any(|pair| {
            matches!(
                pair,
                [b'\n' | b':', b' ' | b'\t'] | [b' ' | b'\t', b'\n'] | [b'\n' | b'\t' | b' ', b'#']
            )
        })
}

/// The part of folding that keeps more-indented lines apart:
/// `/(?:^|\n)([\t ].*)(?:([\n\t ]*)\n(?![\n\t ]))?/g` replaced with `$1$2`.
fn unfold_more_indented(text: &str) -> String {
    let bytes = text.as_bytes();
    let is_blank = |i: usize| matches!(bytes.get(i), Some(b' ' | b'\t'));
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        let line = if i == 0 && is_blank(0) {
            0
        } else if bytes[i] == b'\n' && is_blank(i + 1) {
            i + 1
        } else {
            let next = bytes[i + 1..]
                .iter()
                .position(|b| *b == b'\n')
                .map_or(bytes.len(), |at| i + 1 + at);
            out.push_str(&text[i..next]);
            i = next;
            continue;
        };
        let line_end = text[line..].find(is_line_terminator).map_or(text.len(), |at| line + at);
        let run = bytes[line_end..]
            .iter()
            .take_while(|b| matches!(b, b'\n' | b'\t' | b' '))
            .count();
        // capture next empty lines only at end of indent
        if run > 0 && bytes[line_end + run - 1] == b'\n' {
            out.push_str(&text[line..line_end + run - 1]);
            i = line_end + run;
        } else {
            out.push_str(&text[line..line_end]);
            i = line_end;
        }
    }
    out
}

impl Ctx<'_> {
    fn string_indent(&self, value: &str) -> &str {
        if self.indent.is_empty() && contains_document_marker(value) {
            INDENT_STEP
        } else {
            &self.indent
        }
    }

    fn fold(&self, text: String, indent: &str, mode: Mode) -> Folded {
        let indent_at_start = if mode == Mode::Block {
            Some(self.indent.len())
        } else {
            self.indent_at_start
        };
        fold_flow_lines(text, indent, mode, indent_at_start, self.line_width)
    }

    fn double_quoted_string(&self, value: &str) -> String {
        let json = quote(value);
        let bytes = json.as_bytes();
        let at = |i: usize| bytes.get(i).copied();
        let is_multi_line = !self.implicit_key && len(&json) >= 40;
        let indent = self.string_indent(value);
        let mut text = String::with_capacity(json.len() + 16);
        let mut start = 0;
        let mut i = 0;
        while let Some(mut ch) = at(i) {
            if ch == b' ' && at(i + 1) == Some(b'\\') && at(i + 2) == Some(b'n') {
                // space before newline needs to be escaped to not be folded
                text.push_str(&json[start..i]);
                text.push_str("\\ ");
                i += 1;
                start = i;
                ch = b'\\';
            }
            if ch == b'\\' {
                match at(i + 1) {
                    Some(b'u') => {
                        text.push_str(&json[start..i]);
                        let code = &json[i + 2..i + 6];
                        match code {
                            "0000" => text.push_str("\\0"),
                            "0007" => text.push_str("\\a"),
                            "000b" => text.push_str("\\v"),
                            "001b" => text.push_str("\\e"),
                            code if code.starts_with("00") => {
                                text.push_str("\\x");
                                text.push_str(&code[2..]);
                            }
                            _ => text.push_str(&json[i..i + 6]),
                        }
                        i += 5;
                        start = i + 1;
                    }
                    Some(b'n') => {
                        if !is_multi_line || at(i + 2) == Some(b'"') {
                            i += 1;
                        } else {
                            // folding will eat first newline
                            text.push_str(&json[start..i]);
                            text.push_str("\n\n");
                            while json[i + 2..].starts_with("\\n") && at(i + 4) != Some(b'"') {
                                text.push('\n');
                                i += 2;
                            }
                            text.push_str(indent);
                            // space after newline needs to be escaped to not be folded
                            if at(i + 2) == Some(b' ') {
                                text.push('\\');
                            }
                            i += 1;
                            start = i + 1;
                        }
                    }
                    _ => i += 1,
                }
            }
            i += 1;
        }
        text.push_str(&json[start..]);
        if self.implicit_key {
            text
        } else {
            self.fold(text, indent, Mode::Quoted).text
        }
    }

    fn single_quoted_string(&self, value: &str) -> String {
        let has_blank_at_newline = value
            .as_bytes()
            .windows(2)
            .any(|pair| matches!(pair, [b' ' | b'\t', b'\n'] | [b'\n', b' ' | b'\t']));
        // single quoted string can't have leading or trailing whitespace around newline
        if (self.implicit_key && value.contains('\n')) || has_blank_at_newline {
            return self.double_quoted_string(value);
        }
        let indent = self.string_indent(value);
        let text = after_newlines(&value.replace('\'', "''"), &format!("\n{indent}"));
        let text = format!("'{text}'");
        if self.implicit_key {
            text
        } else {
            self.fold(text, indent, Mode::Flow).text
        }
    }

    fn quoted_string(&self, value: &str) -> String {
        if value.contains('"') && !value.contains('\'') {
            self.single_quoted_string(value)
        } else {
            self.double_quoted_string(value)
        }
    }

    fn block_string(&self, value: &str, item: &ScalarView, flags: &mut Flags) -> String {
        // 1. Block can't end in whitespace unless the last line is non-empty.
        // 2. Strings consisting of only whitespace are best rendered explicitly.
        let trimmed = value.trim_end_matches([' ', '\t']);
        if trimmed.len() < value.len() && trimmed.ends_with('\n') {
            return self.quoted_string(value);
        }
        let indent = if self.indent.is_empty() && (self.force_block_indent || contains_document_marker(value)) {
            INDENT_STEP
        } else {
            &self.indent
        };
        let literal = match item.style {
            Some(ScalarType::BlockFolded) => false,
            Some(ScalarType::BlockLiteral) => true,
            _ => !line_length_over_limit(value, self.line_width, indent.len()),
        };
        if value.is_empty() {
            return if literal { "|\n" } else { ">\n" }.to_owned();
        }
        // determine chomping from whitespace at value end
        let (value, end) = value.split_at(value.trim_end_matches(['\n', '\t', ' ']).len());
        let chomp = match end.find('\n') {
            None => "-", // strip
            Some(newline) if value.is_empty() || newline != end.len() - 1 => {
                flags.chomp_keep = true;
                "+" // keep
            }
            Some(_) => "", // clip
        };
        let end = end.strip_suffix('\n').unwrap_or(end);
        // Line breaks that end the text get no indentation after them.
        let last_run = end.trim_end_matches('\n').len();
        let end = after_newlines(&end[..last_run], indent) + &end[last_run..];
        // determine indent indicator from whitespace at value start
        let start_end = value.len() - value.trim_start_matches([' ', '\n']).len();
        let starts_with_space = value[..start_end].contains(' ');
        let (start, value) = value.split_at(value[..start_end].rfind('\n').map_or(0, |newline| newline + 1));
        let start = after_newlines(start, indent);
        // Leading | or > is added later
        let mut header = String::new();
        if starts_with_space {
            header.push(if indent.is_empty() { '1' } else { '2' }); // root is at -1
        }
        header.push_str(chomp);
        if let Some(comment) = item.comment.as_deref().filter(|comment| !comment.is_empty()) {
            header.push(' ');
            header.push_str(&stringify_comment(&on_one_line(comment)));
            flags.comment = true;
        }
        if !literal {
            let folded = after_newlines(&unfold_more_indented(&double_newlines(value)), indent);
            let body = self.fold(format!("{start}{folded}{end}"), indent, Mode::Block);
            if !body.overflow || item.style == Some(ScalarType::BlockFolded) {
                return format!(">{header}\n{indent}{}", body.text);
            }
        }
        let value = after_newlines(value, indent);
        format!("|{header}\n{indent}{start}{value}{end}")
    }

    fn plain_string(&mut self, value: &str, item: &ScalarView, flags: &mut Flags) -> String {
        let is_multi_line = value.contains('\n');
        let in_flow = self.flows();
        if (self.implicit_key && is_multi_line) || (in_flow && value.contains(['[', ']', '{', '}', ','])) {
            return self.quoted_string(value);
        }
        if needs_quotes(value) {
            return if self.implicit_key || in_flow || !is_multi_line {
                self.quoted_string(value)
            } else {
                self.block_string(value, item, flags)
            };
        }
        if !self.implicit_key && !in_flow && item.style != Some(ScalarType::Plain) && is_multi_line {
            // Where allowed & type not set explicitly, prefer block style for multiline strings
            return self.block_string(value, item, flags);
        }
        if contains_document_marker(value) {
            if self.indent.is_empty() {
                self.force_block_indent = true;
                return self.block_string(value, item, flags);
            } else if self.implicit_key && self.indent == INDENT_STEP {
                return self.quoted_string(value);
            }
        }
        let text = after_newlines(value, &format!("\n{}", self.indent));
        // Verify that output will be parsed as a string, as e.g. plain numbers and
        // booleans get parsed with those types in v1.2 (e.g. '42', 'true' & '0.9e-3'),
        // and others in v1.1.
        if self.actual_string && self.doc.schema.reads_as_other(&text) {
            return self.quoted_string(value);
        }
        if self.implicit_key {
            text
        } else {
            self.fold(text, &self.indent, Mode::Flow).text
        }
    }

    pub(super) fn stringify_string(&mut self, item: &ScalarView, flags: &mut Flags) -> String {
        let value = match &item.value {
            Value::String(value) => value.clone(),
            value => value.to_js_string(),
        };
        let is_control = |c: char| matches!(c, '\0'..='\x08' | '\x0b'..='\x1f' | '\x7f'..='\u{9f}');
        // force double quotes on control characters & unpaired surrogates
        if value.contains(is_control) || !is_well_formed(&value) {
            return self.double_quoted_string(&value);
        }
        match item.style {
            Some(ScalarType::BlockFolded | ScalarType::BlockLiteral) => {
                if self.implicit_key || self.flows() {
                    self.quoted_string(&value) // blocks are not valid inside flow containers
                } else {
                    self.block_string(&value, item, flags)
                }
            }
            Some(ScalarType::QuoteDouble) => self.double_quoted_string(&value),
            Some(ScalarType::QuoteSingle) => self.single_quoted_string(&value),
            Some(ScalarType::Plain) | None => self.plain_string(&value, item, flags),
        }
    }
}

/// `value.replace(/\n+/g, "\n$&")`
fn double_newlines(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut in_run = false;
    for c in text.chars() {
        if c == '\n' && !in_run {
            out.push('\n');
        }
        in_run = c == '\n';
        out.push(c);
    }
    out
}

/// `comment.replace(/ ?[\r\n]+/g, " ")`
fn on_one_line(comment: &str) -> String {
    let mut out = String::with_capacity(comment.len());
    let mut rest = comment;
    while let Some(at) = rest.find(['\r', '\n']) {
        out.push_str(rest[..at].strip_suffix(' ').unwrap_or(&rest[..at]));
        out.push(' ');
        rest = rest[at..].trim_start_matches(['\r', '\n']);
    }
    out + rest
}
