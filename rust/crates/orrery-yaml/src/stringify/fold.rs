//! `stringify/foldFlowLines.js`

use super::MIN_CONTENT_WIDTH;
use orrery_js::string::{from_units, len, units};
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Flow,
    Block,
    Quoted,
}

pub(super) struct Folded {
    pub text: String,
    /// A line stays longer than the limit because it has nowhere to fold.
    pub overflow: bool,
}

const SPACE: u16 = b' ' as u16;
const TAB: u16 = b'\t' as u16;
const NEWLINE: u16 = b'\n' as u16;

/// `text.slice(start, end)`, where a negative position counts from the end.
fn slice(text: &[u16], start: i64, end: i64) -> &[u16] {
    let length = text.len() as i64;
    let clamp = |at: i64| if at < 0 { (length + at).max(0) } else { at.min(length) } as usize;
    text.get(clamp(start)..clamp(end)).unwrap_or(&[])
}

/// Tries to keep input at up to `line_width` characters, splitting only on spaces
/// not followed by newlines or spaces unless `mode` is `Quoted`. Lines are
/// terminated with `\n` and started with `indent`.
pub(super) fn fold_flow_lines(
    source: String,
    indent: &str,
    mode: Mode,
    indent_at_start: Option<usize>,
    line_width: usize,
) -> Folded {
    if line_width == 0 {
        return Folded {
            text: source,
            overflow: false,
        };
    }
    let line_width = line_width as i64;
    let indent_len = indent.len() as i64;
    let min_content_width = if line_width < MIN_CONTENT_WIDTH as i64 {
        0
    } else {
        MIN_CONTENT_WIDTH as i64
    };
    let end_step = (1 + min_content_width).max(1 + line_width - indent_len);
    if len(&source) as i64 <= end_step {
        return Folded {
            text: source,
            overflow: false,
        };
    }
    let text = units(&source);
    let at = |i: i64| usize::try_from(i).ok().and_then(|i| text.get(i)).copied();
    let mut folds: Vec<i64> = Vec::new();
    let mut escaped_folds: HashSet<i64> = HashSet::new();
    let mut end = line_width - indent_len;
    if let Some(indent_at_start) = indent_at_start {
        if indent_at_start as i64 > line_width - min_content_width.max(2) {
            folds.push(0);
        } else {
            end = line_width - indent_at_start as i64;
        }
    }
    let mut split: Option<i64> = None;
    let mut prev: Option<u16> = None;
    let mut overflow = false;
    let mut i = -1;
    let mut esc_start = -1;
    let mut esc_end = -1;
    if mode == Mode::Block {
        i = consume_more_indented_lines(&at, i, indent_len);
        if i != -1 {
            end = i + end_step;
        }
    }
    loop {
        i += 1;
        let Some(first) = at(i) else { break };
        let mut ch = Some(first);
        if mode == Mode::Quoted && first == u16::from(b'\\') {
            esc_start = i;
            i += match at(i + 1).and_then(|next| u8::try_from(next).ok()) {
                Some(b'x') => 3,
                Some(b'u') => 5,
                Some(b'U') => 9,
                _ => 1,
            };
            esc_end = i;
        }
        if first == NEWLINE {
            if mode == Mode::Block {
                i = consume_more_indented_lines(&at, i, indent_len);
            }
            end = i + indent_len + end_step;
            split = None;
        } else {
            let is_text = |c: Option<u16>| c.is_some_and(|c| !matches!(c, SPACE | NEWLINE | TAB));
            // space surrounded by non-space can be replaced with newline + indent
            if first == SPACE && is_text(prev) && is_text(at(i + 1)) {
                split = Some(i);
            }
            if i >= end {
                if let Some(fold) = split {
                    folds.push(fold);
                    end = fold + end_step;
                    split = None;
                } else if mode == Mode::Quoted {
                    // white-space collected at end may stretch past lineWidth
                    while matches!(prev, Some(SPACE | TAB)) {
                        prev = ch;
                        i += 1;
                        ch = at(i);
                        overflow = true;
                    }
                    // Account for newline escape, but don't break preceding escape
                    let fold = if i > esc_end + 1 { i - 2 } else { esc_start - 1 };
                    // Bail out if lineWidth & minContentWidth are shorter than an escape string
                    if !escaped_folds.insert(fold) {
                        return Folded {
                            text: source,
                            overflow: false,
                        };
                    }
                    folds.push(fold);
                    end = fold + end_step;
                    split = None;
                } else {
                    overflow = true;
                }
            }
        }
        prev = ch;
    }
    let Some(first) = folds.first() else {
        return Folded { text: source, overflow };
    };
    let indent = units(indent);
    let mut res = slice(&text, 0, *first).to_vec();
    for (i, fold) in folds.iter().enumerate() {
        let end = folds
            .get(i + 1)
            .copied()
            .filter(|end| *end != 0)
            .unwrap_or(text.len() as i64);
        if *fold == 0 {
            res.clear();
            res.push(NEWLINE);
            res.extend_from_slice(&indent);
            res.extend_from_slice(slice(&text, 0, end));
        } else {
            if mode == Mode::Quoted && escaped_folds.contains(fold) {
                match at(*fold) {
                    Some(c) => res.push(c),
                    None => res.extend("undefined".encode_utf16()),
                }
                res.push(u16::from(b'\\'));
            }
            res.push(NEWLINE);
            res.extend_from_slice(&indent);
            res.extend_from_slice(slice(&text, fold + 1, end));
        }
    }
    Folded {
        text: from_units(&res),
        overflow,
    }
}

/// Presumes `i + 1` is at the start of a line.
/// Gives the index of the last newline in the more-indented block.
fn consume_more_indented_lines(at: &impl Fn(i64) -> Option<u16>, mut i: i64, indent: i64) -> i64 {
    let mut end = i;
    let mut start = i + 1;
    let mut ch = at(start);
    while matches!(ch, Some(SPACE | TAB)) {
        if i < start + indent {
            i += 1;
            ch = at(i);
        } else {
            loop {
                i += 1;
                ch = at(i);
                if ch.is_none_or(|c| c == NEWLINE) {
                    break;
                }
            }
            end = i;
            start = i + 1;
            ch = at(start);
        }
    }
    end
}
