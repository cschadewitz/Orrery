//! Prompt template renderer.
//!
//! Templates are markdown with a handful of directives. Interpolations use the expression language
//! so that the same syntax works in `when:` conditions and in prompts:
//!
//! ```text
//! {{ workItem.title }}
//! {{#if artifacts.review}} ... {{else}} ... {{/if}}
//! {{#each workItem.acceptanceCriteria as criterion}} - {{ criterion }} {{/each}}
//! {{#each items as item, i}} ... {{/each}}
//! {{> partial-id }}
//! {{!-- comment --}}
//! ```
//!
//! Values render as-is (markdown is the output). Objects and arrays render as YAML.

use orrery_js::string::{is_space, len, trim, trim_start};

use crate::expr::parser::stack_exceeded;
use crate::expr::{EvalOptions, JsValue, check_expression, evaluate_expression, truthy};
use orrery_base::{ErrorCode, OrreryError};

#[derive(Default)]
pub struct RenderOptions<'a> {
    pub eval: EvalOptions,
    /// Resolve `{{> name}}` partials.
    pub partials: Option<&'a dyn Fn(&str) -> Option<String>>,
    /// Guard against runaway recursion in partials. 8 when absent.
    pub max_depth: Option<u32>,
    /// Optional authoring bounds; ordinary runtime rendering has neither. In UTF-16 units.
    pub max_output_length: Option<usize>,
    pub max_operations: Option<u64>,
    /// Told of each expression about to be evaluated, with the values in scope there. For a check that
    /// renders without a run's real values: answering `true`, that its value is unknown, renders both
    /// branches of an `{{#if}}`, and the body of an `{{#each}}` once more with [`unknown_item`].
    pub on_expression: Option<OnExpression<'a>>,
}

pub type OnExpression<'a> = &'a dyn Fn(&str, &JsValue, ExpressionUse) -> Result<bool, OrreryError>;

/// What a template does with an expression's value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExpressionUse {
    Value,
    Condition,
    List,
}

/// The bounds for rendering a template outside a run: a preview, or a check of what it reads.
pub struct TemplateAuthoringBounds {
    pub max_output_length: usize,
    pub max_operations: u64,
}

pub const TEMPLATE_AUTHORING_BOUNDS: TemplateAuthoringBounds = TemplateAuthoringBounds {
    max_output_length: 262_144,
    max_operations: 100_000,
};

/// Stands for an item, and its index, of a list that only a run has. Every call gives the same object, so
/// that `strict_eq` tells it from any other.
pub fn unknown_item() -> JsValue {
    thread_local! {
        static UNKNOWN_ITEM: JsValue = JsValue::object::<&str>([]);
    }
    UNKNOWN_ITEM.with(JsValue::clone)
}

/// How deeply blocks may nest before rendering gives up, as Node does when its stack runs out (at about
/// 3,000). Lower than there, so that it fits the smallest stack a thread of ours has.
const MAX_BLOCK_NESTING: u32 = 200;

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Text(String),
    Expr(String),
    Partial(String),
    If {
        cond: String,
        then: Nodes,
        otherwise: Nodes,
    },
    Each {
        src: String,
        item_var: String,
        index_var: Option<String>,
        body: Nodes,
    },
}

/// A block's content. Blocks can nest as deeply as a text is long, so they are dropped from the outside
/// in, without recursion.
#[derive(Debug, Clone, PartialEq, Default)]
struct Nodes(Vec<Node>);

impl Drop for Nodes {
    fn drop(&mut self) {
        let mut rest = std::mem::take(&mut self.0);
        while let Some(mut node) = rest.pop() {
            match &mut node {
                Node::If { then, otherwise, .. } => {
                    rest.append(&mut then.0);
                    rest.append(&mut otherwise.0);
                }
                Node::Each { body, .. } => rest.append(&mut body.0),
                Node::Text(_) | Node::Partial(_) | Node::Expr(_) => {}
            }
        }
    }
}

/// One `{{ … }}` tag: byte offsets of the whole tag, and what is between its braces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tag<'a> {
    pub index: usize,
    pub end: usize,
    pub inner: &'a str,
}

/// A search for one needle that only moves forward, so all its lookups together are linear.
struct Next<'a> {
    src: &'a str,
    needle: &'static str,
    /// `None` until searched; then the last answer, itself `None` when there is no further one.
    at: Option<Option<usize>>,
}

impl<'a> Next<'a> {
    fn new(src: &'a str, needle: &'static str) -> Self {
        Next { src, needle, at: None }
    }

    /// The first occurrence at or after `from`.
    fn from(&mut self, from: usize) -> Option<usize> {
        match self.at {
            // Callers only move forward, so a cached hit at or after `from` is still the first one.
            Some(None) => return None,
            Some(Some(at)) if at >= from => return Some(at),
            _ => {}
        }
        let found = self
            .src
            .get(from..)
            .and_then(|rest| rest.find(self.needle))
            .map(|at| at + from);
        self.at = Some(found);
        found
    }
}

/// Find tags left to right in linear time. A `{{!-- … --}}` comment closes at the first `--}}`, a
/// comment that never closes is read as a plain tag, and a plain tag `{{ … }}` has no `}` inside
/// it. The parser runs on text clients send, so no input may make it slow.
pub fn scan_tags(src: &str) -> ScanTags<'_> {
    let mut open = Next::new(src, "{{");
    let at = open.from(0);
    ScanTags {
        src,
        at,
        open,
        comment: Next::new(src, "{{!--"),
        comment_close: Next::new(src, "--}}"),
        brace: Next::new(src, "}"),
    }
}

pub struct ScanTags<'a> {
    src: &'a str,
    /// Where the next tag may open.
    at: Option<usize>,
    open: Next<'a>,
    comment: Next<'a>,
    comment_close: Next<'a>,
    brace: Next<'a>,
}

impl<'a> Iterator for ScanTags<'a> {
    type Item = Tag<'a>;

    fn next(&mut self) -> Option<Tag<'a>> {
        while let Some(i) = self.at {
            if self.src[i..].starts_with("{{!--")
                && let Some(close) = self.comment_close.from(i + 5)
            {
                self.at = self.open.from(close + 4);
                return Some(Tag {
                    index: i,
                    end: close + 4,
                    inner: &self.src[i + 2..close + 2],
                });
            }
            let Some(brace) = self.brace.from(i + 2) else {
                // No `}` left, so neither a plain tag nor a comment can close.
                self.at = None;
                return None;
            };
            if self.src.as_bytes().get(brace + 1) == Some(&b'}') {
                self.at = self.open.from(brace + 2);
                return Some(Tag {
                    index: i,
                    end: brace + 2,
                    inner: &self.src[i + 2..brace],
                });
            }
            // A plain tag starting before `brace` would stop at the same `}` and fail too, but a
            // comment starting before it can still close later.
            self.at = match self.comment.from(i + 1) {
                Some(comment) if comment < brace => Some(comment),
                _ => self.open.from(brace + 1),
            };
        }
        None
    }
}

fn is_line_break(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || c == '$'
}

fn is_ident_part(c: char) -> bool {
    is_ident_start(c) || c.is_ascii_digit()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EachTag {
    pub src: String,
    pub item_var: String,
    pub index_var: Option<String>,
}

/// Parse `#each <src> as <item>[, <index>]` without backtracking: what
/// `/^#each\s+(.+?)\s+as\s+([A-Za-z_$][\w$]*)(?:\s*,\s*([A-Za-z_$][\w$]*))?$/` captures, which is
/// cubic in a run of spaces inside the tag.
pub fn parse_each_tag(tag: &str) -> Option<EachTag> {
    let rest = tag.strip_prefix("#each")?;
    let (before, last) = split_ident(tag)?;
    // `<item>, <index>` starts earlier than `<item>` alone, and the lazy source preferred it.
    if let Some(before_comma) = trim_end(before).strip_suffix(',') {
        let (before, first) = split_ident(trim_end(before_comma))?;
        let src = source_before(rest, before, tag)?;
        return Some(EachTag {
            src,
            item_var: first.to_owned(),
            index_var: Some(last.to_owned()),
        });
    }
    let src = source_before(rest, before, tag)?;
    Some(EachTag {
        src,
        item_var: last.to_owned(),
        index_var: None,
    })
}

fn trim_end(s: &str) -> &str {
    s.trim_end_matches(is_space)
}

/// `s` as what comes before the identifier it ends in, and that identifier.
fn split_ident(s: &str) -> Option<(&str, &str)> {
    let head = s.trim_end_matches(is_ident_part);
    let ident = &s[head.len()..];
    ident.starts_with(is_ident_start).then_some((head, ident))
}

/// `before` ends with `as` and white space; the source is what lies between `#each` and that `as`,
/// with white space on both sides of it.
fn source_before(after_each: &str, before: &str, tag: &str) -> Option<String> {
    let before_as = trim_end(before);
    if before_as.len() == before.len() {
        return None;
    }
    let region_end = before_as.strip_suffix("as")?.len();
    let region = after_each.get(..region_end.checked_sub(tag.len() - after_each.len())?)?;
    let source = trim(region);
    if source.is_empty() {
        // All white space: the greedy leading `\s+` gives back characters until `.+?` can take one
        // that is not a line break, with at least one left for the trailing `\s+`.
        let units: Vec<char> = region.chars().collect();
        let middle = units.get(1..units.len().saturating_sub(1))?;
        return middle.iter().rev().find(|c| !is_line_break(**c)).map(char::to_string);
    }
    let spaced = region.starts_with(is_space) && region.ends_with(is_space);
    (spaced && !source.contains(is_line_break)).then(|| source.to_owned())
}

fn render_error(message: impl AsRef<str>) -> OrreryError {
    OrreryError::new(ErrorCode::TemplateRender, message)
}

enum Open {
    If { cond: String, then: Option<Nodes> },
    Each(EachTag),
}

#[derive(Default)]
struct Frame {
    nodes: Nodes,
    open: Option<Open>,
}

fn parse_template(src: &str) -> Result<Nodes, OrreryError> {
    let mut stack: Vec<Frame> = Vec::new();
    let mut top = Frame::default();
    let mut last = 0;
    for m in scan_tags(src) {
        let text = &src[last..m.index];
        if !text.is_empty() {
            top.nodes.0.push(Node::Text(text.to_owned()));
        }
        last = m.end;
        let tag = trim(m.inner);
        if tag.starts_with('!') {
            continue;
        }
        if let Some(cond) = tag.strip_prefix("#if ") {
            let open = Open::If {
                cond: trim(cond).to_owned(),
                then: None,
            };
            stack.push(std::mem::replace(
                &mut top,
                Frame {
                    nodes: Nodes::default(),
                    open: Some(open),
                },
            ));
        } else if tag == "else" {
            match &mut top.open {
                Some(Open::If { then: then @ None, .. }) => *then = Some(std::mem::take(&mut top.nodes)),
                _ => return Err(render_error("unexpected {{else}}")),
            }
        } else if tag == "/if" {
            let nodes = std::mem::take(&mut top.nodes);
            let (Some(Open::If { cond, then }), Some(parent)) = (top.open.take(), stack.pop()) else {
                return Err(render_error("unexpected {{/if}}"));
            };
            top = parent;
            let (then, otherwise) = match then {
                Some(then) => (then, nodes),
                None => (nodes, Nodes::default()),
            };
            top.nodes.0.push(Node::If { cond, then, otherwise });
        } else if tag.starts_with("#each ") {
            let Some(each) = parse_each_tag(tag) else {
                return Err(render_error(format!("malformed each: {{{{{tag}}}}}")));
            };
            let open = Some(Open::Each(each));
            stack.push(std::mem::replace(
                &mut top,
                Frame {
                    nodes: Nodes::default(),
                    open,
                },
            ));
        } else if tag == "/each" {
            let body = std::mem::take(&mut top.nodes);
            let (Some(Open::Each(each)), Some(parent)) = (top.open.take(), stack.pop()) else {
                return Err(render_error("unexpected {{/each}}"));
            };
            top = parent;
            let EachTag {
                src,
                item_var,
                index_var,
            } = each;
            top.nodes.0.push(Node::Each {
                src,
                item_var,
                index_var,
                body,
            });
        } else if let Some(name) = tag.strip_prefix('>') {
            top.nodes.0.push(Node::Partial(trim(name).to_owned()));
        } else {
            top.nodes.0.push(Node::Expr(tag.to_owned()));
        }
    }
    let tail = &src[last..];
    if !tail.is_empty() {
        top.nodes.0.push(Node::Text(tail.to_owned()));
    }
    match top.open {
        None => Ok(top.nodes),
        Some(open) => {
            let kind = if matches!(open, Open::If { .. }) { "if" } else { "each" };
            Err(render_error(format!("unclosed {{{{#{kind}}}}} block")))
        }
    }
}

pub fn format_value(v: &JsValue) -> Result<String, OrreryError> {
    match v {
        JsValue::Undefined | JsValue::Null => Ok(String::new()),
        JsValue::String(s) => Ok(s.to_string()),
        JsValue::Number(_) | JsValue::Bool(_) => Ok(v.to_js_string().to_string()),
        JsValue::Array(_) | JsValue::Object(_) => Ok(crate::util::yaml::stringify_value(v)),
        JsValue::Host(_) => Ok(crate::util::yaml::stringify_value(&JsValue::object(v.entries()))),
        JsValue::Method(_) => Err(OrreryError::plain("Tag not resolved for Function value")),
    }
}

struct Renderer<'a> {
    opts: &'a RenderOptions<'a>,
    /// Operations left, or `None` when they are not counted.
    remaining: Option<u64>,
}

/// Text being built, with its length in UTF-16 units kept beside it.
#[derive(Default)]
struct Output {
    text: String,
    length: usize,
}

impl Renderer<'_> {
    fn consume(&mut self) -> Result<(), OrreryError> {
        match &mut self.remaining {
            None => Ok(()),
            Some(0) => Err(render_error("preview operation bound exceeded")),
            Some(left) => {
                *left -= 1;
                Ok(())
            }
        }
    }

    fn append(&self, out: &mut Output, value: &str) -> Result<(), OrreryError> {
        if let Some(max) = self.opts.max_output_length {
            out.length += len(value);
            if out.length > max {
                return Err(render_error("preview output bound exceeded"));
            }
        }
        out.text.push_str(value);
        Ok(())
    }

    /// Whether the value of `src` is one that only a run has.
    fn unknown(&self, src: &str, ctx: &JsValue, used: ExpressionUse) -> Result<bool, OrreryError> {
        self.opts.on_expression.map_or(Ok(false), |tell| tell(src, ctx, used))
    }

    fn evaluate(&self, src: &str, ctx: &JsValue) -> Result<JsValue, OrreryError> {
        evaluate_expression(src, ctx, &self.opts.eval)
    }

    fn render(&mut self, nodes: &Nodes, ctx: &JsValue, depth: u32, nesting: u32) -> Result<String, OrreryError> {
        if nesting > MAX_BLOCK_NESTING {
            return Err(stack_exceeded());
        }
        self.render_nodes(nodes, ctx, depth, nesting + 1)
    }

    fn render_nodes(&mut self, nodes: &Nodes, ctx: &JsValue, depth: u32, nesting: u32) -> Result<String, OrreryError> {
        let mut out = Output::default();
        for n in &nodes.0 {
            self.consume()?;
            match n {
                Node::Text(s) => self.append(&mut out, s)?,
                Node::Expr(src) => {
                    self.unknown(src, ctx, ExpressionUse::Value)?;
                    let value = format_value(&self.evaluate(src, ctx)?)?;
                    self.append(&mut out, &value)?;
                }
                Node::If { cond, then, otherwise } => {
                    if self.unknown(cond, ctx, ExpressionUse::Condition)? {
                        for branch in [then, otherwise] {
                            let text = self.render(branch, ctx, depth, nesting)?;
                            self.append(&mut out, &text)?;
                        }
                        continue;
                    }
                    let branch = if truthy(&self.evaluate(cond, ctx)?) {
                        then
                    } else {
                        otherwise
                    };
                    let text = self.render(branch, ctx, depth, nesting)?;
                    self.append(&mut out, &text)?;
                }
                Node::Each {
                    src,
                    item_var,
                    index_var,
                    body,
                } => {
                    let unknown = self.unknown(src, ctx, ExpressionUse::List)?;
                    let items = match self.evaluate(src, ctx)? {
                        JsValue::Array(items) => items.to_vec(),
                        entries @ (JsValue::Object(_) | JsValue::Host(_)) => entries
                            .entries()
                            .into_iter()
                            .map(|(k, v)| JsValue::array([JsValue::String(k), v]))
                            .collect(),
                        _ => Vec::new(),
                    };
                    let items = items.into_iter().enumerate().map(|(i, item)| (JsValue::from(i), item));
                    let once_more = unknown.then(|| (unknown_item(), unknown_item()));
                    for (i, item) in items.chain(once_more) {
                        self.consume()?;
                        let mut scope = match ctx {
                            JsValue::Object(entries) => (**entries).clone(),
                            _ => crate::expr::JsObject::default(),
                        };
                        scope.insert(item_var.as_str().into(), item);
                        if let Some(index_var) = index_var {
                            scope.insert(index_var.as_str().into(), i);
                        }
                        let text = self.render(body, &JsValue::Object(scope.into()), depth, nesting)?;
                        self.append(&mut out, &text)?;
                    }
                }
                Node::Partial(name) => {
                    if depth > self.opts.max_depth.unwrap_or(8) {
                        return Err(render_error(format!("partial nesting too deep at {name}")));
                    }
                    let Some(body) = self.opts.partials.and_then(|find| find(name)) else {
                        return Err(OrreryError::new(
                            ErrorCode::TemplateNotFound,
                            format!("partial '{name}' not found"),
                        ));
                    };
                    let text = self.render(&parse_template(&body)?, ctx, depth + 1, nesting)?;
                    self.append(&mut out, &text)?;
                }
            }
        }
        Ok(out.text)
    }
}

/// Render `body` against `context`, an object.
pub fn render_template(body: &str, context: &JsValue, options: &RenderOptions<'_>) -> Result<String, OrreryError> {
    let nodes = parse_template(body)?;
    Renderer {
        opts: options,
        remaining: options.max_operations,
    }
    .render(&nodes, context, 0, 0)
}

/// Parse-only check used by workflow validation: the error's message, or `None` when it parses.
pub fn check_template(body: &str) -> Option<String> {
    parse_template(body).err().map(|e| e.message().to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenamedPartial {
    pub text: String,
    /// How many tags changed.
    pub count: usize,
}

/// `src` with every `{{> from }}` partial tag naming exactly `from` changed to name `to`, and
/// nothing else changed: the tag's spacing, every other tag, comments and text keep their bytes
/// (#1606). It scans tags as the parser does, so a partial inside a `{{!-- … --}}` comment is left
/// alone.
pub fn rename_partial(src: &str, from: &str, to: &str) -> RenamedPartial {
    let mut text = String::with_capacity(src.len());
    let mut last = 0;
    let mut count = 0;
    for m in scan_tags(src) {
        let Some(rest) = trim_start(m.inner).strip_prefix('>') else {
            continue;
        };
        if trim(rest) != from {
            continue;
        }
        // The name sits between `>` plus its spaces and the tag's trailing spaces.
        let start = m.end - 2 - trim_start(rest).len();
        text.push_str(&src[last..start]);
        text.push_str(to);
        last = start + from.len();
        count += 1;
    }
    text.push_str(&src[last..]);
    RenamedPartial { text, count }
}

/// Parse every branch for authoring diagnostics and exact-ID partial references without rendering.
/// Each name once, in the order it first appears.
pub fn template_references(body: &str) -> Result<Vec<String>, OrreryError> {
    fn walk(nodes: &Nodes, partials: &mut Vec<String>, nesting: u32) -> Result<(), OrreryError> {
        if nesting > MAX_BLOCK_NESTING {
            return Err(stack_exceeded());
        }
        let check = |expression: &str| match check_expression(expression) {
            Some(_) => Err(render_error("invalid template expression")),
            None => Ok(()),
        };
        for node in &nodes.0 {
            match node {
                Node::Text(_) => {}
                Node::Partial(name) => {
                    if !partials.contains(name) {
                        partials.push(name.clone());
                    }
                }
                Node::Expr(src) => check(src)?,
                Node::If { cond, then, otherwise } => {
                    check(cond)?;
                    walk(then, partials, nesting + 1)?;
                    walk(otherwise, partials, nesting + 1)?;
                }
                Node::Each { src, body, .. } => {
                    check(src)?;
                    walk(body, partials, nesting + 1)?;
                }
            }
        }
        Ok(())
    }
    let mut partials = Vec::new();
    walk(&parse_template(body)?, &mut partials, 0)?;
    Ok(partials)
}

/// The expressions `body` puts into its text, or repeats over, in every branch. None when it does not parse.
pub fn template_values(body: &str) -> Vec<String> {
    fn walk(nodes: &Nodes, values: &mut Vec<String>, nesting: u32) -> bool {
        nesting <= MAX_BLOCK_NESTING
            && nodes.0.iter().all(|node| match node {
                Node::Text(_) | Node::Partial(_) => true,
                Node::Expr(src) => {
                    values.push(src.clone());
                    true
                }
                Node::If { then, otherwise, .. } => {
                    walk(then, values, nesting + 1) && walk(otherwise, values, nesting + 1)
                }
                Node::Each { src, body, .. } => {
                    values.push(src.clone());
                    walk(body, values, nesting + 1)
                }
            })
    }
    let mut values = Vec::new();
    match parse_template(body) {
        Ok(nodes) if walk(&nodes, &mut values, 0) => values,
        _ => Vec::new(),
    }
}
