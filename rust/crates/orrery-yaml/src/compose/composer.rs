//! Makes documents of the stream of tokens (`compose/composer.js`, `compose/compose-doc.js`).

use super::props::{Next, Where, resolve_end, resolve_props};
use super::{Ctx, problem, range_of, token_pos};
use crate::directives::{Directives, complaint_pos};
use crate::document::Document;
use crate::error::{ErrorCode, ErrorPos, ParseError};
use crate::nodes::{Node, Range};
use crate::parse::cst::{Cst, SourceToken, Token, TokenId, TokenType, slice};
use crate::schema::{Schema, Version};
use std::rc::Rc;

struct Composer {
    cst: Rc<Cst>,
    keep_source_tokens: bool,
    directives: Directives,
    doc: Option<Document>,
    done: Vec<Document>,
    at_directives: bool,
    prelude: Vec<String>,
    errors: Vec<ParseError>,
    warnings: Vec<ParseError>,
}

/// The comment in the lines before or after a document, and whether a blank line ends it.
fn parse_prelude(prelude: &[String]) -> (String, bool) {
    let mut comment = String::new();
    let mut at_comment = false;
    let mut after_empty_line = false;
    let mut i = 0;
    while let Some(source) = prelude.get(i) {
        match source.as_bytes().first() {
            Some(b'#') => {
                if !comment.is_empty() {
                    comment.push_str(if after_empty_line { "\n\n" } else { "\n" });
                }
                comment.push_str(if source.len() > 1 { &source[1..] } else { " " });
                at_comment = true;
                after_empty_line = false;
            }
            Some(b'%') => {
                if !prelude.get(i + 1).is_some_and(|next| next.starts_with('#')) {
                    i += 1;
                }
                at_comment = false;
            }
            _ => {
                // This may be wrong after doc-end, but in that case it doesn't matter
                if !at_comment {
                    after_empty_line = true;
                }
                at_comment = false;
            }
        }
        i += 1;
    }
    (comment, after_empty_line)
}

fn prepend(comment: &str, node: &Node) {
    if let Some(mut meta) = node.meta_mut() {
        meta.comment_before = Some(match meta.comment_before.as_deref() {
            Some(before) if !before.is_empty() => format!("{comment}\n{before}"),
            _ => comment.to_owned(),
        });
    }
}

fn append(slot: &mut Option<String>, comment: String) {
    *slot = Some(match slot.as_deref() {
        Some(old) if !old.is_empty() => format!("{old}\n{comment}"),
        _ => comment,
    });
}

impl Composer {
    fn error(&mut self, pos: ErrorPos, code: ErrorCode, message: impl Into<String>) {
        self.errors.push(problem(pos, code, message));
    }

    fn decorate(&mut self, doc: &mut Document, after_doc: bool) {
        let (comment, after_empty_line) = parse_prelude(&self.prelude);
        if !comment.is_empty() {
            if after_doc {
                append(&mut doc.comment, comment);
            } else if after_empty_line || doc.directives.doc_start || doc.contents.is_nullish() {
                doc.comment_before = Some(comment);
            } else {
                let first = match &doc.contents {
                    Node::Map(map) if map.borrow().flow != Some(true) => {
                        map.borrow().items.first().map(|pair| pair.key.clone())
                    }
                    Node::Seq(seq) if seq.borrow().flow != Some(true) => {
                        seq.borrow().items.first().map(|item| match item {
                            Node::Pair(pair) => pair.key.clone(),
                            item => item.clone(),
                        })
                    }
                    _ => None,
                };
                prepend(&comment, first.as_ref().unwrap_or(&doc.contents));
            }
        }
        doc.errors.append(&mut self.errors);
        doc.warnings.append(&mut self.warnings);
        self.prelude.clear();
    }

    /// Advance the composer by one &cst token.
    fn next(&mut self, id: TokenId) {
        let cst = self.cst.clone();
        let token = &cst.tokens[id];
        let source = || slice(&cst.text, token.offset(), token.source_len().unwrap_or(0));
        match token {
            Token::Directive { offset, len } => {
                if let Some((relative, message, is_warning)) = self.directives.add(source()) {
                    let pos = complaint_pos(*offset, *len, relative);
                    let list = if is_warning {
                        &mut self.warnings
                    } else {
                        &mut self.errors
                    };
                    list.push(problem(pos, ErrorCode::BadDirective, message));
                }
                self.prelude.push(source().to_owned());
                self.at_directives = true;
            }
            Token::Document {
                offset,
                start,
                value,
                end,
            } => {
                let mut doc = self.compose_doc(*offset, start, *value, end.as_deref().unwrap_or(&[]));
                if self.at_directives && !doc.directives.doc_start {
                    let message = "Missing directives-end/doc-start indicator line";
                    self.error(token_pos(&cst, token), ErrorCode::MissingChar, message);
                }
                self.decorate(&mut doc, false);
                self.done.extend(self.doc.replace(doc));
                self.at_directives = false;
            }
            Token::Source(SourceToken {
                kind: TokenType::ByteOrderMark | TokenType::Space,
                ..
            }) => {}
            Token::Source(SourceToken {
                kind: TokenType::Comment | TokenType::Newline,
                ..
            }) => {
                self.prelude.push(source().to_owned());
            }
            Token::Error { message, source } => {
                let message = match source.source(&cst.text) {
                    "" => message.clone(),
                    source => format!("{message}: {}", orrery_js::json::quote(source)),
                };
                let error = problem(token_pos(&cst, token), ErrorCode::UnexpectedToken, message);
                match &mut self.doc {
                    Some(doc) if !self.at_directives => doc.errors.push(error),
                    _ => self.errors.push(error),
                }
            }
            Token::DocEnd { offset, len, end } => {
                let Some(mut doc) = self.doc.take() else {
                    let message = "Unexpected doc-end without preceding document";
                    self.error(token_pos(&cst, token), ErrorCode::UnexpectedToken, message);
                    return;
                };
                doc.directives.doc_end = true;
                let (comment, end) = self.in_document(&doc, |ctx| {
                    resolve_end(ctx, end.as_deref().unwrap_or(&[]), offset + len, true)
                });
                self.decorate(&mut doc, true);
                if let Some(comment) = comment {
                    append(&mut doc.comment, comment);
                }
                if let Some(range) = &mut doc.range {
                    range[2] = end;
                }
                self.doc = Some(doc);
            }
            token => {
                let message = format!("Unsupported token {}", token.kind().as_str());
                self.error(token_pos(&cst, token), ErrorCode::UnexpectedToken, message);
            }
        }
    }

    fn in_document<T>(&mut self, doc: &Document, f: impl FnOnce(&mut Ctx<'_>) -> T) -> T {
        f(&mut Ctx {
            cst: &self.cst.clone(),
            directives: &doc.directives,
            schema: doc.schema.clone(),
            keep_source_tokens: self.keep_source_tokens,
            at_key: false,
            at_root: true,
            depth: 0,
            errors: &mut self.errors,
            warnings: &mut self.warnings,
        })
    }

    fn new_document(&mut self) -> Document {
        let directives = self.directives.at_document();
        let version = if directives.explicit {
            directives.version
        } else {
            Version::V1_2
        };
        Document::with(directives, Schema::new(version))
    }

    fn compose_doc(
        &mut self,
        offset: usize,
        start: &[SourceToken],
        value: Option<TokenId>,
        end: &[SourceToken],
    ) -> Document {
        let mut doc = self.new_document();
        let mut doc_start = false;
        let (contents, comment, range) = self.in_document(&doc, |ctx| {
            let value_token = ctx.token(value);
            let props = resolve_props(
                ctx,
                start,
                Where {
                    flow: None,
                    indicator: TokenType::DocStart,
                    next: value_token.map(Next::from).or_else(|| end.first().map(Next::from)),
                    offset,
                    parent_indent: 0,
                    start_on_newline: true,
                },
            );
            if props.found.is_some() {
                doc_start = true;
                if value_token.is_some_and(Token::is_block_collection) && !props.has_newline {
                    ctx.error(
                        ErrorPos::at(props.end),
                        ErrorCode::MissingChar,
                        "Block collection cannot start on same line with directives-end marker",
                    );
                }
            }
            let contents = match value {
                Some(value) => ctx.compose_node(value, &props),
                None => ctx.compose_empty_node(props.end, Some(start), &props),
            };
            let content_end = range_of(&contents)[2];
            let (comment, end) = resolve_end(ctx, end, content_end, false);
            let range: Range = [offset, content_end, end];
            (contents, comment, range)
        });
        doc.directives.doc_start = doc_start;
        doc.contents = contents;
        doc.comment = comment;
        doc.range = Some(range);
        doc
    }

    /// Call at end of input to yield any remaining document. A stream without one still gives an
    /// empty document, with the comments and directives that were found.
    fn end(&mut self) {
        if let Some(mut doc) = self.doc.take() {
            self.decorate(&mut doc, true);
            self.done.push(doc);
        } else {
            let end = self.cst.text.len();
            let mut doc = self.new_document();
            if self.at_directives {
                self.error(
                    ErrorPos::at(end),
                    ErrorCode::MissingChar,
                    "Missing directives-end indicator line",
                );
            }
            doc.range = Some([0, end, end]);
            self.decorate(&mut doc, false);
            self.done.push(doc);
        }
    }
}

/// The first document of a text. A second one is an error in it.
pub(crate) fn compose_first(cst: Rc<Cst>, keep_source_tokens: bool) -> Document {
    let mut composer = Composer {
        cst: cst.clone(),
        keep_source_tokens,
        directives: Directives::new(Version::V1_2),
        doc: None,
        done: Vec::new(),
        at_directives: false,
        prelude: Vec::new(),
        errors: Vec::new(),
        warnings: Vec::new(),
    };
    for id in &cst.stream {
        composer.next(*id);
        if composer.done.len() > 1 {
            break;
        }
    }
    if composer.done.len() < 2 {
        composer.end();
    }
    let mut docs = composer.done.into_iter();
    let mut doc = docs.next().unwrap_or_default();
    if let Some([start, end, _]) = docs.next().and_then(|second| second.range) {
        doc.errors.push(problem(
            ErrorPos::range(start, end),
            ErrorCode::MultipleDocs,
            "Source contains multiple documents; please use YAML.parseAllDocuments()",
        ));
    }
    doc
}
