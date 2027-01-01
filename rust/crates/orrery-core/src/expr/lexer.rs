//! Tokenizer for Orrery's condition/expression language.
//!
//! It reads UTF-16 units, as the TypeScript does, because the positions in its messages count them.

use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError};

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    Num(f64),
    Str(Rc<str>),
    Ident(Rc<str>),
    Op(&'static str),
    Eof,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    /// Offset in UTF-16 units.
    pub pos: usize,
}

const OPS: [&str; 22] = [
    "==", "!=", "<=", ">=", "&&", "||", "<", ">", "!", "+", "-", "*", "/", "%", "(", ")", "[", "]", ".", ",", "?", ":",
];

fn is_digit(c: u16) -> bool {
    (u16::from(b'0')..=u16::from(b'9')).contains(&c)
}

fn is_ident_start(c: u16) -> bool {
    u8::try_from(c).is_ok_and(|b| b.is_ascii_alphabetic() || b == b'_' || b == b'$')
}

fn is_ident_part(c: u16) -> bool {
    is_ident_start(c) || is_digit(c)
}

fn is_space(c: u16) -> bool {
    char::from_u32(u32::from(c)).is_some_and(orrery_js::string::is_space)
}

fn text(units: &[u16]) -> String {
    orrery_js::string::from_units(units)
}

fn syntax_error(message: String, src: &str) -> OrreryError {
    let mut details = serde_json::Map::new();
    details.insert("src".into(), src.into());
    OrreryError::new(ErrorCode::ExpressionSyntax, message).with_details(details)
}

pub fn tokenize(src: &str) -> Result<Vec<Token>, OrreryError> {
    let units = orrery_js::string::units(src);
    let mut out = Vec::new();
    let mut i = 0;
    let run = |from: usize, part: fn(u16) -> bool| {
        let mut end = from;
        while units.get(end).is_some_and(|c| part(*c)) {
            end += 1;
        }
        end
    };
    while let Some(&c) = units.get(i) {
        if is_space(c) {
            i += 1;
            continue;
        }
        if is_digit(c) {
            let mut end = run(i, is_digit);
            if units.get(end) == Some(&u16::from(b'.')) && units.get(end + 1).is_some_and(|c| is_digit(*c)) {
                end = run(end + 1, is_digit);
            }
            let value = text(&units[i..end]).parse().unwrap_or(f64::NAN);
            out.push(Token {
                kind: TokenKind::Num(value),
                pos: i,
            });
            i = end;
            continue;
        }
        if c == u16::from(b'\'') || c == u16::from(b'"') {
            let mut j = i + 1;
            let mut s: Vec<u16> = Vec::new();
            while let Some(&unit) = units.get(j) {
                if unit == c {
                    break;
                }
                match units.get(j + 1) {
                    Some(&e) if unit == u16::from(b'\\') => {
                        j += 1;
                        s.push(match u8::try_from(e) {
                            Ok(b'n') => u16::from(b'\n'),
                            Ok(b't') => u16::from(b'\t'),
                            _ => e,
                        });
                    }
                    _ => s.push(unit),
                }
                j += 1;
            }
            if j >= units.len() {
                return Err(syntax_error(format!("unterminated string at {i}"), src));
            }
            out.push(Token {
                kind: TokenKind::Str(text(&s).into()),
                pos: i,
            });
            i = j + 1;
            continue;
        }
        if is_ident_start(c) {
            // `-` is never part of an identifier: `vars.x-1` must lex as `vars.x`, `-`, `1`.
            // Keys containing a hyphen are reachable via bracket access: `steps['review-verdict']`.
            let end = run(i, is_ident_part);
            out.push(Token {
                kind: TokenKind::Ident(text(&units[i..end]).into()),
                pos: i,
            });
            i = end;
            continue;
        }
        let op = OPS.iter().find(|op| {
            op.bytes()
                .enumerate()
                .all(|(at, b)| units.get(i + at) == Some(&u16::from(b)))
        });
        let Some(op) = op else {
            return Err(syntax_error(
                format!("unexpected character '{}' at {i}", text(&[c])),
                src,
            ));
        };
        out.push(Token {
            kind: TokenKind::Op(op),
            pos: i,
        });
        i += op.len();
    }
    out.push(Token {
        kind: TokenKind::Eof,
        pos: i,
    });
    Ok(out)
}
