//! What stands before and after a node on its lines (`resolve-props.js`, `resolve-end.js`).

use super::Ctx;
use crate::error::{ErrorCode, ErrorPos};
use crate::parse::cst::{SourceToken, Token, TokenType};

/// The first token after the properties.
#[derive(Clone, Copy)]
pub(super) struct Next {
    kind: TokenType,
    offset: usize,
    is_empty: bool,
}

impl From<&Token> for Next {
    fn from(token: &Token) -> Self {
        Self {
            kind: token.kind(),
            offset: token.offset(),
            is_empty: token.source_len() == Some(0),
        }
    }
}

impl From<&SourceToken> for Next {
    fn from(token: &SourceToken) -> Self {
        Self {
            kind: token.kind,
            offset: token.offset,
            is_empty: token.len == 0,
        }
    }
}

pub(super) struct Where<'a> {
    /// `flow map` or `flow sequence`, inside one.
    pub flow: Option<&'a str>,
    pub indicator: TokenType,
    pub next: Option<Next>,
    pub offset: usize,
    pub parent_indent: usize,
    pub start_on_newline: bool,
}

#[derive(Debug, Default)]
pub(super) struct Props {
    pub comma: Option<SourceToken>,
    pub found: Option<SourceToken>,
    pub space_before: bool,
    pub comment: String,
    pub has_newline: bool,
    pub anchor: Option<SourceToken>,
    pub tag: Option<SourceToken>,
    pub newline_after_prop: Option<SourceToken>,
    pub end: usize,
    pub start: usize,
}

const NOT_SEPARATED: &str = "Tags and anchors must be separated from the next token by white space";
const TAB_INDENT: &str = "Tabs are not allowed as indentation";
const COMMENT_NOT_SEPARATED: &str = "Comments must be separated from other tokens by white space characters";

/// A comment's text; an empty one is a space.
fn comment_text(source: &str) -> &str {
    match &source[1..] {
        "" => " ",
        text => text,
    }
}

pub(super) fn resolve_props(ctx: &mut Ctx<'_>, tokens: &[SourceToken], at: Where<'_>) -> Props {
    let Where {
        flow,
        indicator,
        next,
        offset,
        parent_indent,
        start_on_newline,
    } = at;
    let text = &ctx.cst.clone().text;
    let mut props = Props::default();
    let mut at_newline = start_on_newline;
    let mut has_space = start_on_newline;
    let mut comment_sep = String::new();
    let mut req_space = false;
    let mut tab: Option<SourceToken> = None;
    let mut start = None;
    let next_kind = next.map(|next| next.kind);
    for token in tokens {
        let source = token.source(text);
        if req_space {
            if !matches!(token.kind, TokenType::Space | TokenType::Newline | TokenType::Comma) {
                ctx.error(ErrorPos::at(token.offset), ErrorCode::MissingChar, NOT_SEPARATED);
            }
            req_space = false;
        }
        if let Some(tab) = tab.take()
            && at_newline
            && !matches!(token.kind, TokenType::Comment | TokenType::Newline)
        {
            ctx.error(tab.pos(), ErrorCode::TabAsIndent, TAB_INDENT);
        }
        match token.kind {
            TokenType::Space => {
                // At the doc level, tabs at line start may be parsed
                // as leading white space rather than indentation.
                // In a flow collection, only the parser handles indent.
                if flow.is_none()
                    && (indicator != TokenType::DocStart || next_kind != Some(TokenType::FlowCollection))
                    && source.contains('\t')
                {
                    tab = Some(*token);
                }
                has_space = true;
            }
            TokenType::Comment => {
                if !has_space {
                    ctx.error(token.pos(), ErrorCode::MissingChar, COMMENT_NOT_SEPARATED);
                }
                if !props.comment.is_empty() {
                    props.comment.push_str(&comment_sep);
                }
                props.comment.push_str(comment_text(source));
                comment_sep.clear();
                at_newline = false;
            }
            TokenType::Newline => {
                if at_newline {
                    if !props.comment.is_empty() {
                        props.comment.push_str(source);
                    } else if props.found.is_none() || indicator != TokenType::SeqItemInd {
                        props.space_before = true;
                    }
                } else {
                    comment_sep.push_str(source);
                }
                at_newline = true;
                props.has_newline = true;
                if props.anchor.is_some() || props.tag.is_some() {
                    props.newline_after_prop = Some(*token);
                }
                has_space = true;
            }
            TokenType::Anchor => {
                if props.anchor.is_some() {
                    ctx.error(
                        token.pos(),
                        ErrorCode::MultipleAnchors,
                        "A node can have at most one anchor",
                    );
                }
                if source.ends_with(':') {
                    ctx.warn(
                        ErrorPos::at(token.end() - 1),
                        ErrorCode::BadAlias,
                        "Anchor ending in : is ambiguous",
                    );
                }
                props.anchor = Some(*token);
                start.get_or_insert(token.offset);
                at_newline = false;
                has_space = false;
                req_space = true;
            }
            TokenType::Tag => {
                if props.tag.is_some() {
                    ctx.error(token.pos(), ErrorCode::MultipleTags, "A node can have at most one tag");
                }
                props.tag = Some(*token);
                start.get_or_insert(token.offset);
                at_newline = false;
                has_space = false;
                req_space = true;
            }
            kind if kind == indicator => {
                // Could here handle preceding comments differently
                if props.anchor.is_some() || props.tag.is_some() {
                    let message = format!("Anchors and tags must be after the {source} indicator");
                    ctx.error(token.pos(), ErrorCode::BadPropOrder, message);
                }
                if props.found.is_some() {
                    let message = format!("Unexpected {source} in {}", flow.unwrap_or("collection"));
                    ctx.error(token.pos(), ErrorCode::UnexpectedToken, message);
                }
                props.found = Some(*token);
                at_newline = matches!(indicator, TokenType::SeqItemInd | TokenType::ExplicitKeyInd);
                has_space = false;
            }
            TokenType::Comma if flow.is_some() => {
                if props.comma.is_some() {
                    let message = format!("Unexpected , in {}", flow.unwrap_or_default());
                    ctx.error(token.pos(), ErrorCode::UnexpectedToken, message);
                }
                props.comma = Some(*token);
                at_newline = false;
                has_space = false;
            }
            kind => {
                let message = format!("Unexpected {} token", kind.as_str());
                ctx.error(token.pos(), ErrorCode::UnexpectedToken, message);
                at_newline = false;
                has_space = false;
            }
        }
    }
    props.end = tokens.last().map_or(offset, SourceToken::end);
    if req_space
        && let Some(next) = next
        && !matches!(next.kind, TokenType::Space | TokenType::Newline | TokenType::Comma)
        && !(next.kind == TokenType::Scalar && next.is_empty)
    {
        ctx.error(ErrorPos::at(next.offset), ErrorCode::MissingChar, NOT_SEPARATED);
    }
    if let Some(tab) = tab
        && ((at_newline && tab.indent <= parent_indent)
            || matches!(next_kind, Some(TokenType::BlockMap | TokenType::BlockSeq)))
    {
        ctx.error(tab.pos(), ErrorCode::TabAsIndent, TAB_INDENT);
    }
    props.start = start.unwrap_or(props.end);
    props
}

/// The comment after a node, and where what follows it on the line ends.
/// The place `units` UTF-16 units after `offset`.
pub(super) fn advance(text: &str, offset: usize, units: usize) -> usize {
    let mut left = units;
    let mut end = offset;
    for c in text.get(offset..).unwrap_or_default().chars() {
        if left == 0 {
            break;
        }
        left = left.saturating_sub(orrery_js::string::len(c.encode_utf8(&mut [0; 4])));
        end += c.len_utf8();
    }
    end + left
}

pub(super) fn resolve_end(
    ctx: &mut Ctx<'_>,
    end: &[SourceToken],
    offset: usize,
    req_space: bool,
) -> (Option<String>, usize) {
    let mut comment: Option<String> = None;
    let mut has_space = false;
    let mut sep = String::new();
    for token in end {
        let source = token.source(&ctx.cst.text);
        match token.kind {
            TokenType::Space => has_space = true,
            TokenType::Comment => {
                let text = comment_text(source);
                match &mut comment {
                    None => comment = Some(text.to_owned()),
                    Some(comment) => {
                        comment.push_str(&sep);
                        comment.push_str(text);
                    }
                }
                sep.clear();
                if req_space && !has_space {
                    ctx.error(token.pos(), ErrorCode::MissingChar, COMMENT_NOT_SEPARATED);
                }
            }
            TokenType::Newline => {
                if comment.is_some() {
                    sep.push_str(source);
                }
                has_space = true;
            }
            kind => {
                let message = format!("Unexpected {} at node end", kind.as_str());
                ctx.error(token.pos(), ErrorCode::UnexpectedToken, message);
            }
        }
    }
    let straight_after = offset + end.iter().map(|token| token.len).sum::<usize>();
    if end.first().is_none_or(|first| first.offset == offset)
        && end.last().is_none_or(|last| last.end() == straight_after)
    {
        return (comment, straight_after);
    }
    // In a broken document the tokens need not come straight after `offset`. The package still adds
    // up their lengths from there.
    let text = &ctx.cst.text;
    let units = end.iter().map(|token| orrery_js::string::len(token.source(text))).sum();
    (comment, advance(text, offset, units))
}

pub(super) fn empty_scalar_position(offset: usize, before: Option<&[SourceToken]>) -> usize {
    let Some(before) = before else { return offset };
    let is_blank =
        |token: &SourceToken| matches!(token.kind, TokenType::Space | TokenType::Comment | TokenType::Newline);
    let mut offset = offset;
    for (i, token) in before.iter().enumerate().rev() {
        if is_blank(token) {
            offset = offset.saturating_sub(token.len);
            continue;
        }
        // Technically, an empty scalar is immediately after the last non-empty
        // node, but it's more useful to place it after any whitespace.
        for token in before[i + 1..]
            .iter()
            .take_while(|token| token.kind == TokenType::Space)
        {
            offset += token.len;
        }
        break;
    }
    offset
}

/// Whether a key spans lines. `None` is no key.
pub(super) fn contains_newline(ctx: &Ctx<'_>, key: Option<&Token>) -> bool {
    let is_newline = |tokens: &[SourceToken]| tokens.iter().any(|token| token.kind == TokenType::Newline);
    let mut stack: Vec<&Token> = key.into_iter().collect();
    while let Some(token) = stack.pop() {
        match token {
            Token::FlowScalar { source, end } => {
                if source.source(&ctx.cst.text).contains('\n') || end.as_deref().is_some_and(is_newline) {
                    return true;
                }
            }
            Token::FlowCollection { items, .. } => {
                for item in items {
                    if is_newline(&item.start) || item.sep.as_deref().is_some_and(is_newline) {
                        return true;
                    }
                    stack.extend(
                        [item.key, item.value]
                            .into_iter()
                            .flatten()
                            .map(|id| &ctx.cst.tokens[id]),
                    );
                }
            }
            _ => return true,
        }
    }
    false
}
