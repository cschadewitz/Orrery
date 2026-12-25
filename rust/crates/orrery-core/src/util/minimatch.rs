//! One path segment of a glob, as the minimatch that Node 24 carries reads it: braces, classes,
//! `*`, `?` and the extended forms `@(a|b)`, `!(a)`. Node replaces every backslash in a pattern
//! with `/` before it gets here, so nothing in a pattern is ever escaped.

use orrery_base::OrreryError;
use orrery_js::regexp;
use orrery_js::regexp::RegExp;
use orrery_js::string::{from_units, join_halves, len, units};

use crate::expr::parser::stack_exceeded;

const MAX_LENGTH: usize = 64 * 1024;
const EXPANSION_MAX: usize = 100_000;
const EXPANSION_MAX_LENGTH: usize = 4_000_000;

/// Stand-ins for a brace that must not open or close a group. No path holds a NUL.
const ESCAPED_OPEN: &str = "\0O";
const ESCAPED_CLOSE: &str = "\0C";

/// Braces inside braces, and extended globs in one segment. Node goes on until its stack is full, some
/// thousands later; the limit is low enough for any thread's stack and far above any real pattern.
const MAX_GROUPS: usize = 100;

/// Refuses a pattern, or a segment that braces grew into, that is longer than minimatch reads.
pub(super) fn check_length(pattern: &str) -> Result<(), OrreryError> {
    if len(pattern) > MAX_LENGTH {
        return Err(OrreryError::plain("pattern is too long"));
    }
    Ok(())
}

/// `{a,b}` and `{1..3}` written out, without repeats.
pub(super) fn expand_braces(pattern: &str) -> Result<Vec<String>, OrreryError> {
    if !regexp!(r"\{(?:(?!\{).)*\}").test(pattern) {
        return Ok(vec![pattern.to_owned()]);
    }
    if brace_depth(pattern) > MAX_GROUPS {
        return Err(stack_exceeded());
    }
    let pattern = match pattern.strip_prefix("{}") {
        Some(rest) => format!("{ESCAPED_OPEN}{ESCAPED_CLOSE}{rest}"),
        None => pattern.to_owned(),
    };
    let mut out = indexmap::IndexSet::new();
    for text in expand(pattern, true) {
        out.insert(text.replace(ESCAPED_OPEN, "{").replace(ESCAPED_CLOSE, "}"));
    }
    Ok(out.into_iter().collect())
}

fn brace_depth(pattern: &str) -> usize {
    let mut depth = 0_usize;
    let mut deepest = 0;
    for c in pattern.chars() {
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        deepest = deepest.max(depth);
    }
    deepest
}

struct Balanced<'a> {
    pre: &'a str,
    body: &'a str,
    post: &'a str,
}

/// The first balanced `{…}`; with braces that do not balance, the outermost pair that does.
fn balanced(text: &str) -> Option<Balanced<'_>> {
    let find = |what: char, from: usize| text.get(from..).and_then(|rest| rest.find(what)).map(|at| at + from);
    let mut open = find('{', 0);
    let mut close = find('}', open.map_or(0, |at| at + 1));
    let mut at = open?;
    close.filter(|at| *at > 0)?;
    let mut begins = Vec::new();
    let mut left = text.len();
    let mut right = None;
    let mut found = None;
    loop {
        if Some(at) == open {
            begins.push(at);
            open = find('{', at + 1);
        } else if begins.len() == 1 {
            found = begins.pop().zip(close);
        } else {
            if let Some(begin) = begins.pop()
                && begin < left
            {
                left = begin;
                right = close;
            }
            close = find('}', at + 1);
        }
        at = match (open, close) {
            _ if found.is_some() => break,
            (Some(open), Some(close)) => open.min(close),
            (None, Some(close)) => close,
            // `ai < bi && ai >= 0 ? ai : bi` is -1 once no `}` is left.
            (_, None) => break,
        };
    }
    if !begins.is_empty()
        && let Some(right) = right
    {
        found = Some((left, right));
    }
    let (start, end) = found?;
    Some(Balanced {
        pre: &text[..start],
        body: &text[start + 1..end],
        post: &text[end + 1..],
    })
}

/// `body` split at the commas that are not inside braces of their own.
fn comma_parts(body: &str) -> Vec<String> {
    /// Goes on from the last part: only a comma starts a new one.
    fn add(parts: &mut Vec<String>, text: &str) {
        let mut pieces = text.split(',');
        if let (Some(last), Some(piece)) = (parts.last_mut(), pieces.next()) {
            last.push_str(piece);
        }
        parts.extend(pieces.map(str::to_owned));
    }
    let mut parts = vec![String::new()];
    let mut rest = body;
    while let Some(Balanced { pre, body, post }) = balanced(rest) {
        add(&mut parts, pre);
        if let Some(last) = parts.last_mut() {
            last.push_str(&format!("{{{body}}}"));
        }
        rest = post;
    }
    add(&mut parts, rest);
    parts
}

fn combine(acc: &[String], pre: &str, values: &[String], drop_empties: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut length = 0;
    for start in acc {
        for value in values {
            if out.len() >= EXPANSION_MAX {
                return out;
            }
            let expansion = format!("{start}{pre}{value}");
            if drop_empties && expansion.is_empty() {
                continue;
            }
            length += expansion.len();
            if length > EXPANSION_MAX_LENGTH {
                return out;
            }
            out.push(expansion);
        }
    }
    out
}

/// `{1..3}`, `{01..10..2}` or `{a..e}`.
fn sequence(body: &str, letters: bool) -> Vec<String> {
    let parts: Vec<&str> = body.split("..").collect();
    let numeric = |text: &str| -> f64 {
        let number = orrery_js::number::from_string(text);
        if number.is_nan() {
            text.chars().next().map_or(f64::NAN, |c| f64::from(u32::from(c)))
        } else {
            number
        }
    };
    let [from, to, ..] = parts[..] else { return Vec::new() };
    let (x, y) = (numeric(from), numeric(to));
    let width = from.len().max(to.len());
    let mut step = parts.get(2).map_or(1.0, |text| numeric(text).abs().max(1.0));
    let down = y < x;
    if down {
        step = -step;
    }
    let padded = parts.iter().any(|part| regexp!(r"^-?0\d").test(part));
    let mut out = Vec::new();
    let mut length = 0;
    let mut i = x;
    while (if down { i >= y } else { i <= y }) && out.len() < EXPANSION_MAX {
        let text = if letters {
            let letter = char::from_u32(i as u32).filter(|c| *c != '\\');
            letter.map(String::from).unwrap_or_default()
        } else {
            let text = orrery_js::number::to_string(i);
            if padded && text.len() < width {
                let zeros = "0".repeat(width - text.len());
                match text.strip_prefix('-') {
                    Some(digits) => format!("-{zeros}{digits}"),
                    None => format!("{zeros}{text}"),
                }
            } else {
                text
            }
        };
        length += text.len();
        if length > EXPANSION_MAX_LENGTH {
            break;
        }
        out.push(text);
        let next = i + step;
        if next == i {
            break;
        }
        i = next;
    }
    out
}

fn expand(mut text: String, mut top: bool) -> Vec<String> {
    let nothing = [String::new()];
    let mut acc = vec![String::new()];
    let mut drop_empties = false;
    let mut first_group = true;
    loop {
        let Some(Balanced { pre, body, post }) = balanced(&text) else {
            return combine(&acc, &text, &nothing, drop_empties);
        };
        let last = post.is_empty();
        if pre.ends_with('$') {
            acc = combine(&acc, &format!("{pre}{{{body}}}"), &nothing, drop_empties && last);
            first_group = false;
        } else {
            let numbers = regexp!(r"^-?\d+\.\.-?\d+(?:\.\.-?\d+)?$").test(body);
            let letters = regexp!(r"^[a-zA-Z]\.\.[a-zA-Z](?:\.\.-?\d+)?$").test(body);
            let is_sequence = numbers || letters;
            if !is_sequence && !body.contains(',') {
                if regexp!(r",(?!,).*\}").test(post) {
                    text = format!("{pre}{{{body}{ESCAPED_CLOSE}{post}");
                    top = true;
                    continue;
                }
                return combine(&acc, &format!("{pre}{{{body}}}{post}"), &nothing, drop_empties);
            }
            if first_group {
                drop_empties = top && !is_sequence;
                first_group = false;
            }
            let values = if is_sequence {
                sequence(body, letters)
            } else {
                let mut parts = comma_parts(body);
                if let [only] = &mut parts[..] {
                    let only = std::mem::take(only);
                    parts = expand(only, false)
                        .into_iter()
                        .map(|part| format!("{{{part}}}"))
                        .collect();
                }
                if let [only] = &parts[..] {
                    vec![only.clone()]
                } else {
                    let drops = drop_empties && last && pre.is_empty() && acc.iter().all(String::is_empty);
                    let mut values = Vec::new();
                    let mut length = 0;
                    'parts: for part in parts {
                        for value in expand(part, false) {
                            if drops && value.is_empty() {
                                continue;
                            }
                            length += value.len();
                            if values.len() >= EXPANSION_MAX || length > EXPANSION_MAX_LENGTH {
                                break 'parts;
                            }
                            values.push(value);
                        }
                    }
                    values
                }
            };
            acc = combine(&acc, pre, &values, drop_empties && last);
        }
        if last {
            return acc;
        }
        text = post.to_owned();
    }
}

/// One segment of a pattern.
pub(super) enum Segment {
    /// `**`: any number of directories.
    GlobStar,
    /// A name to be found as it is written.
    Name(String),
    Magic(RegExp),
}

impl Segment {
    pub(super) fn parse(glob: &str, nocase: bool) -> Result<Segment, OrreryError> {
        check_length(glob)?;
        if glob == "**" {
            return Ok(Segment::GlobStar);
        }
        if glob.is_empty() {
            return Ok(Segment::Name(String::new()));
        }
        if regexp!(r"[!?+*@]\(", "g").match_all(glob).len() > MAX_GROUPS {
            return Err(stack_exceeded());
        }
        Ast::parse(glob).segment(nocase)
    }

    /// Whether this segment, `**` included, takes `name`.
    pub(super) fn test(&self, name: &str) -> bool {
        match self {
            Segment::GlobStar => true,
            Segment::Name(own) => own == name,
            Segment::Magic(pattern) => pattern.test(name),
        }
    }
}

const NO_TRAVERSAL: &str = r"(?!(?:^|/)\.\.?(?:$|/))";
const NO_DOT: &str = r"(?!\.)";
const STAR: &str = "[^/]*?";
const STAR_NOT_EMPTY: &str = "[^/]+?";
const MAX_EXTGLOB_DEPTH: usize = 2;

/// `s.replace(/[-[\]{}()*+?.,\\^$|#\s]/g, "\\$&")` for one character.
fn push_escaped(out: &mut String, c: char) {
    if "-[]{}()*+?.,\\^$|#".contains(c) || orrery_js::string::is_space(c) {
        out.push('\\');
    }
    out.push(c);
}

/// The UTF-16 units of `text`: minimatch reads a character outside the BMP as two, which matters in `[…]`.
fn unit_chars(text: &str) -> Vec<char> {
    let units = units(text);
    units
        .iter()
        .flat_map(|unit| from_units(&[*unit]).chars().next())
        .collect()
}

/// The text a regular-expression source without magic stands for.
fn unescaped(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut chars = source.chars();
    while let Some(c) = chars.next() {
        out.push(if c == '\\' { chars.next().unwrap_or(c) } else { c });
    }
    out
}

struct Class {
    source: String,
    unicode: bool,
    /// How many characters of the glob it took.
    taken: usize,
    magic: bool,
}

/// `[[:alpha:]]` and its like: the source, whether it needs the `u` flag, whether it is the negation
/// of what it says.
const POSIX_CLASSES: [(&str, &str, bool, bool); 14] = [
    ("[:alnum:]", r"\p{L}\p{Nl}\p{Nd}", true, false),
    ("[:alpha:]", r"\p{L}\p{Nl}", true, false),
    ("[:ascii:]", r"\x00-\x7f", false, false),
    ("[:blank:]", r"\p{Zs}\t", true, false),
    ("[:cntrl:]", r"\p{Cc}", true, false),
    ("[:digit:]", r"\p{Nd}", true, false),
    ("[:graph:]", r"\p{Z}\p{C}", true, true),
    ("[:lower:]", r"\p{Ll}", true, false),
    ("[:print:]", r"\p{C}", true, false),
    ("[:punct:]", r"\p{P}", true, false),
    ("[:space:]", r"\p{Z}\t\r\n\v\f", true, false),
    ("[:upper:]", r"\p{Lu}", true, false),
    ("[:word:]", r"\p{L}\p{Nl}\p{Nd}\p{Pc}", true, false),
    ("[:xdigit:]", r"A-Fa-f0-9", false, false),
];

fn class_escaped(c: char) -> String {
    if "[]\\-".contains(c) {
        format!("\\{c}")
    } else {
        c.to_string()
    }
}

/// The class that starts at `glob[at]`, or `None` when its `]` is missing and the `[` is just a
/// character.
fn parse_class(glob: &[char], at: usize) -> Option<Class> {
    // A class that can match nothing makes the whole pattern match nothing.
    let never = || {
        Some(Class {
            source: "$.".to_owned(),
            unicode: false,
            taken: glob.len() - at,
            magic: true,
        })
    };
    let mut ranges: Vec<String> = Vec::new();
    let mut negated: Vec<&str> = Vec::new();
    let mut i = at + 1;
    let mut started = false;
    let mut unicode = false;
    let mut negate = false;
    let mut end = None;
    let mut range_start: Option<char> = None;
    'text: while let Some(&c) = glob.get(i) {
        if (c == '!' || c == '^') && i == at + 1 {
            negate = true;
            i += 1;
            continue;
        }
        if c == ']' && started {
            end = Some(i + 1);
            break;
        }
        started = true;
        if c == '[' {
            for (name, source, needs_unicode, negative) in POSIX_CLASSES {
                if glob[i..].iter().copied().take(name.len()).eq(name.chars()) {
                    if range_start.is_some() {
                        return never();
                    }
                    i += name.len();
                    if negative {
                        negated.push(source);
                    } else {
                        ranges.push(source.to_owned());
                    }
                    unicode |= needs_unicode;
                    continue 'text;
                }
            }
        }
        if let Some(start) = range_start.take() {
            if c > start {
                ranges.push(format!("{}-{}", class_escaped(start), class_escaped(c)));
            } else if c == start {
                ranges.push(class_escaped(c));
            }
            i += 1;
        } else if glob.get(i + 1) == Some(&'-') && glob.get(i + 2) == Some(&']') {
            ranges.push(format!("{}\\-", class_escaped(c)));
            i += 2;
        } else if glob.get(i + 1) == Some(&'-') {
            range_start = Some(c);
            i += 2;
        } else {
            ranges.push(class_escaped(c));
            i += 1;
        }
    }
    let end = end?;
    let taken = end - at;
    if ranges.is_empty() && negated.is_empty() {
        return never();
    }
    if let ([only], [], false) = (&ranges[..], &negated[..], negate) {
        let text: Vec<char> = only.chars().collect();
        if let [c] | ['\\', c] = text[..] {
            let mut source = String::new();
            push_escaped(&mut source, c);
            return Some(Class {
                source,
                unicode: false,
                taken,
                magic: false,
            });
        }
    }
    let positive = format!("[{}{}]", if negate { "^" } else { "" }, ranges.concat());
    let negative = format!("[{}{}]", if negate { "" } else { "^" }, negated.concat());
    let source = match (ranges.is_empty(), negated.is_empty()) {
        (false, false) => format!("({positive}|{negative})"),
        (false, true) => positive,
        _ => negative,
    };
    Some(Class {
        source,
        unicode,
        taken,
        magic: true,
    })
}

fn extended(c: char) -> bool {
    matches!(c, '!' | '?' | '+' | '*' | '@')
}

#[derive(Clone)]
enum Part {
    Text(String),
    Node(usize),
}

struct Node {
    /// `!`, `?`, `+`, `*` or `@` for an extended glob, whose parts are its alternatives.
    kind: Option<char>,
    parts: Vec<Part>,
    parent: Option<usize>,
    index_in_parent: usize,
    magic: Option<bool>,
    unicode: bool,
    /// An extended glob without any text: `!()`.
    empty: bool,
    /// The glob it was read from, kept from before the negations are filled in.
    text: Option<String>,
}

/// What a node becomes: the source, whether it has magic, whether it needs the `u` flag.
type Source = (String, bool, bool);

/// A segment with its extended globs, from minimatch's `AST`. Node 0 is the root. Its text is in UTF-16
/// units, so the two halves of a pair are joined only in the source that it makes.
struct Ast {
    nodes: Vec<Node>,
    negations: Vec<usize>,
    filled: bool,
}

impl Ast {
    fn parse(glob: &str) -> Ast {
        let mut ast = Ast {
            nodes: Vec::new(),
            negations: Vec::new(),
            filled: false,
        };
        let root = ast.node(None, None);
        ast.read(&unit_chars(glob), root, 0, 0);
        ast
    }

    fn node(&mut self, kind: Option<char>, parent: Option<usize>) -> usize {
        let id = self.nodes.len();
        if kind == Some('!') && !self.filled {
            self.negations.push(id);
        }
        self.nodes.push(Node {
            kind,
            parts: Vec::new(),
            parent,
            index_in_parent: parent.map_or(0, |parent| self.nodes[parent].parts.len()),
            magic: kind.map(|_| true),
            unicode: false,
            empty: false,
            text: None,
        });
        id
    }

    fn push(&mut self, node: usize, part: Part) {
        if !matches!(&part, Part::Text(text) if text.is_empty()) {
            self.nodes[node].parts.push(part);
        }
    }

    fn can_adopt_any(&self, node: usize, c: char) -> bool {
        match self.nodes[node].kind {
            Some('!' | '?' | '@') => matches!(c, '?' | '@'),
            Some('*' | '+') => matches!(c, '*' | '+' | '?' | '@'),
            _ => false,
        }
    }

    /// Reads `glob` from `at` into `node` and returns where it stopped.
    fn read(&mut self, glob: &[char], node: usize, at: usize, depth: usize) -> usize {
        let mut in_class = false;
        let mut class_start = 0;
        let mut class_negated = false;
        // Keeps extended globs that stand inside `[…]` out of it. `i` is already past `c`.
        let mut class = |c: char, i: usize| -> bool {
            if in_class {
                if i == class_start + 1 {
                    class_negated |= c == '^' || c == '!';
                } else if c == ']' && !(i == class_start + 2 && class_negated) {
                    in_class = false;
                }
                true
            } else if c == '[' {
                (in_class, class_start, class_negated) = (true, i, false);
                true
            } else {
                false
            }
        };
        let mut text = String::new();
        if self.nodes[node].kind.is_none() {
            let mut i = at;
            while let Some(&c) = glob.get(i) {
                i += 1;
                if !class(c, i) && extended(c) && glob.get(i) == Some(&'(') && depth <= MAX_EXTGLOB_DEPTH {
                    self.push(node, Part::Text(std::mem::take(&mut text)));
                    let inner = self.node(Some(c), Some(node));
                    i = self.read(glob, inner, i, depth + 1);
                    self.push(node, Part::Node(inner));
                    continue;
                }
                text.push(c);
            }
            self.push(node, Part::Text(text));
            return i;
        }
        let mut i = at + 1;
        let mut part = self.node(None, Some(node));
        let mut parts = Vec::new();
        while let Some(&c) = glob.get(i) {
            i += 1;
            if class(c, i) {
                text.push(c);
                continue;
            }
            if extended(c) && glob.get(i) == Some(&'(') && (depth <= MAX_EXTGLOB_DEPTH || self.can_adopt_any(node, c)) {
                let deeper = usize::from(!self.can_adopt_any(node, c));
                self.push(part, Part::Text(std::mem::take(&mut text)));
                let inner = self.node(Some(c), Some(part));
                self.push(part, Part::Node(inner));
                i = self.read(glob, inner, i, depth + deeper);
                continue;
            }
            match c {
                '|' => {
                    self.push(part, Part::Text(std::mem::take(&mut text)));
                    parts.push(part);
                    part = self.node(None, Some(node));
                }
                ')' => {
                    if text.is_empty() && self.nodes[node].parts.is_empty() {
                        self.nodes[node].empty = true;
                    }
                    self.push(part, Part::Text(text));
                    parts.push(part);
                    self.nodes[node].parts.extend(parts.into_iter().map(Part::Node));
                    return i;
                }
                _ => text.push(c),
            }
        }
        // No closing parenthesis: it was not an extended glob after all.
        let own = &mut self.nodes[node];
        own.kind = None;
        own.magic = None;
        own.parts = vec![Part::Text(glob[at - 1..].iter().collect())];
        i
    }

    fn text(&mut self, node: usize) -> String {
        if let Some(text) = &self.nodes[node].text {
            return text.clone();
        }
        let parts: Vec<String> = self.nodes[node]
            .parts
            .clone()
            .into_iter()
            .map(|part| match part {
                Part::Text(text) => text,
                Part::Node(node) => self.text(node),
            })
            .collect();
        let text = match self.nodes[node].kind {
            Some(kind) => format!("{kind}({})", parts.join("|")),
            None => parts.concat(),
        };
        self.nodes[node].text = Some(text.clone());
        text
    }

    /// The extended glob that is all `child` holds, when `node` is one as well.
    fn only_grandchild(&self, node: usize, child: usize) -> Option<(char, char, usize)> {
        let kind = self.nodes[node].kind?;
        match (self.nodes[child].kind, &self.nodes[child].parts[..]) {
            (None, [Part::Node(grandchild)]) => Some((kind, self.nodes[*grandchild].kind?, *grandchild)),
            _ => None,
        }
    }

    fn adopt(&mut self, node: usize, index: usize, grandchild: usize) {
        let parts = self.nodes[grandchild].parts.clone();
        for part in &parts {
            if let Part::Node(id) = part {
                self.nodes[*id].parent = Some(node);
            }
        }
        self.nodes[node].parts.splice(index..=index, parts);
        self.nodes[node].text = None;
    }

    /// Folds extended globs that hold nothing but another: `*(+(a|b))` is `*(a|b)`.
    fn flatten(&mut self, node: usize) {
        if self.nodes[node].kind.is_none() {
            for part in self.nodes[node].parts.clone() {
                if let Part::Node(child) = part {
                    self.flatten(child);
                }
            }
        } else {
            for _ in 0..10 {
                let mut done = true;
                let mut index = 0;
                while let Some(part) = self.nodes[node].parts.get(index).cloned() {
                    if let Part::Node(child) = part {
                        self.flatten(child);
                        if let Some((kind, inner, grandchild)) = self.only_grandchild(node, child) {
                            done &= !self.fold(node, index, kind, inner, grandchild);
                        }
                    }
                    index += 1;
                }
                if done {
                    break;
                }
            }
        }
        self.nodes[node].text = None;
    }

    fn fold(&mut self, node: usize, index: usize, kind: char, inner: char, grandchild: usize) -> bool {
        let adopts = matches!(
            (kind, inner),
            ('!' | '@' | '+' | '?', '@') | ('?', '?') | ('+', '+') | ('*', '*' | '+' | '?' | '@')
        );
        let adopts_with_nothing = matches!((kind, inner), ('!' | '@', '?') | ('+', '?' | '*'));
        if adopts {
            self.adopt(node, index, grandchild);
            return true;
        }
        if adopts_with_nothing {
            let blank = self.node(None, Some(grandchild));
            self.nodes[blank].parts.push(Part::Text(String::new()));
            self.nodes[grandchild].parts.push(Part::Node(blank));
            self.adopt(node, index, grandchild);
            return true;
        }
        if self.nodes[node].parts.len() != 1 {
            return false;
        }
        let becomes = match (kind, inner) {
            ('!', '!') => '@',
            ('?', '*' | '+') => '*',
            ('@', other) => other,
            ('+', '?' | '*') => '*',
            _ => return false,
        };
        let parts = self.nodes[grandchild].parts.clone();
        for part in &parts {
            if let Part::Node(id) = part {
                self.nodes[*id].parent = Some(node);
            }
        }
        let own = &mut self.nodes[node];
        own.parts = parts;
        own.kind = Some(becomes);
        own.text = None;
        own.empty = false;
        true
    }

    /// Gives every alternative of a `!(…)` what comes after it, so that it refuses whole names.
    fn fill_negations(&mut self) {
        self.text(0);
        self.filled = true;
        while let Some(negation) = self.negations.pop() {
            if self.nodes[negation].kind != Some('!') {
                continue;
            }
            let mut at = negation;
            while let Some(parent) = self.nodes[at].parent {
                let mut i = self.nodes[at].index_in_parent + 1;
                while self.nodes[parent].kind.is_none() && i < self.nodes[parent].parts.len() {
                    for alternative in self.nodes[negation].parts.clone() {
                        if let Part::Node(alternative) = alternative {
                            let part = self.nodes[parent].parts[i].clone();
                            self.copy_in(alternative, part);
                        }
                    }
                    i += 1;
                }
                at = parent;
            }
        }
    }

    fn copy_in(&mut self, node: usize, part: Part) {
        let part = match part {
            Part::Text(text) => Part::Text(text),
            Part::Node(original) => {
                let copy = self.node(self.nodes[original].kind, Some(node));
                for part in self.nodes[original].parts.clone() {
                    self.copy_in(copy, part);
                }
                Part::Node(copy)
            }
        };
        self.push(node, part);
    }

    fn is_start(&self, node: usize) -> bool {
        let Some(parent) = self.nodes[node].parent else {
            return true;
        };
        self.is_start(parent)
            && self.nodes[parent]
                .parts
                .iter()
                .take(self.nodes[node].index_in_parent)
                .all(|part| matches!(part, Part::Node(earlier) if self.nodes[*earlier].kind == Some('!')))
    }

    fn is_end(&self, node: usize) -> bool {
        let Some(parent) = self.nodes[node].parent else {
            return true;
        };
        if self.nodes[parent].kind == Some('!') {
            return true;
        }
        self.is_end(parent)
            && (self.nodes[node].kind.is_none()
                || self.nodes[node].index_in_parent + 1 == self.nodes[parent].parts.len())
    }

    fn segment(mut self, nocase: bool) -> Result<Segment, OrreryError> {
        self.flatten(0);
        self.fill_negations();
        let (source, magic, unicode) = self.source(0, None);
        let source = join_halves(source);
        if !magic {
            return Ok(Segment::Name(unescaped(&source)));
        }
        let flags = format!("{}{}", if nocase { "i" } else { "" }, if unicode { "u" } else { "" });
        RegExp::new(&format!("^{source}$"), &flags)
            .map(Segment::Magic)
            .map_err(OrreryError::foreign)
    }

    /// `allow_dot` says whether a name that starts with a dot may match here; `None` is what the
    /// root starts with.
    fn source(&mut self, node: usize, allow_dot: Option<bool>) -> Source {
        match self.nodes[node].kind {
            None => self.sequence_source(node, allow_dot),
            Some(kind) => self.extended_source(node, kind, allow_dot.unwrap_or(false)),
        }
    }

    fn sequence_source(&mut self, node: usize, allow_dot: Option<bool>) -> Source {
        let (start, end) = (self.is_start(node), self.is_end(node));
        let parts = self.nodes[node].parts.clone();
        let not_empty = start && end && parts.iter().all(|part| matches!(part, Part::Text(_)));
        let mut source = String::new();
        for part in &parts {
            let (text, magic, unicode) = match part {
                Part::Text(glob) => simple_source(glob, self.nodes[node].magic.unwrap_or(false), not_empty),
                Part::Node(child) => self.source(*child, allow_dot),
            };
            source.push_str(&text);
            let own = &mut self.nodes[node];
            own.magic = Some(own.magic.unwrap_or(false) || magic);
            own.unicode |= unicode;
        }
        let dot = allow_dot.unwrap_or(false);
        let mut before = "";
        if start && let Some(Part::Text(first)) = parts.first() {
            let special = |at: usize| matches!(source.as_bytes().get(at), Some(b'[' | b'.'));
            if !(parts.len() == 1 && matches!(first.as_str(), "." | "..")) {
                if (dot && special(0))
                    || (source.starts_with(r"\.") && special(2))
                    || (source.starts_with(r"\.\.") && special(4))
                {
                    before = NO_TRAVERSAL;
                } else if !dot && special(0) {
                    before = NO_DOT;
                }
            }
        }
        let negated = self.nodes[node]
            .parent
            .is_some_and(|parent| self.nodes[parent].kind == Some('!'));
        let after = if end && self.filled && negated { r"(?:$|\/)" } else { "" };
        let own = &mut self.nodes[node];
        let magic = *own.magic.get_or_insert(false);
        (format!("{before}{source}{after}"), magic, own.unicode)
    }

    fn alternatives(&mut self, node: usize, dot: bool) -> String {
        let whole = self.is_start(node) && self.is_end(node);
        let mut out = Vec::new();
        for part in self.nodes[node].parts.clone() {
            if let Part::Node(child) = part {
                let (source, _, unicode) = self.source(child, Some(dot));
                self.nodes[node].unicode |= unicode;
                if !(whole && source.is_empty()) {
                    out.push(source);
                }
            }
        }
        out.join("|")
    }

    fn extended_source(&mut self, node: usize, kind: char, dot: bool) -> Source {
        let start = self.is_start(node);
        let mut body = self.alternatives(node, dot);
        if start && self.is_end(node) && body.is_empty() && kind != '!' {
            // Nothing in it: the text stands for itself.
            let text = self.text(node);
            let own = &mut self.nodes[node];
            own.parts = vec![Part::Text(text.clone())];
            own.kind = None;
            own.magic = None;
            return (text, false, false);
        }
        let repeated = matches!(kind, '*' | '+');
        let mut later = if !repeated || dot {
            String::new()
        } else {
            self.alternatives(node, true)
        };
        if later == body {
            later.clear();
        }
        if !later.is_empty() {
            body = format!("(?:{body})(?:{later})*?");
        }
        let no_dot = if start && !dot { NO_DOT } else { "" };
        let source = match kind {
            '!' if self.nodes[node].empty => format!("{no_dot}{STAR_NOT_EMPTY}"),
            // `!()` must match something, but `!(x)` can match nothing.
            '!' => format!("(?:(?!(?:{body})){no_dot}{STAR})"),
            '@' => format!("(?:{body})"),
            '?' => format!("(?:{body})?"),
            '+' if !later.is_empty() => format!("(?:{body})"),
            '*' if !later.is_empty() => format!("(?:{body})?"),
            _ => format!("(?:{body}){kind}"),
        };
        let own = &mut self.nodes[node];
        (source, *own.magic.get_or_insert(false), own.unicode)
    }
}

/// The source for text without extended globs.
fn simple_source(glob: &str, mut magic: bool, not_empty: bool) -> Source {
    let chars: Vec<char> = glob.chars().collect();
    let only_stars = chars.iter().all(|c| *c == '*');
    let mut source = String::new();
    let mut unicode = false;
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        i += 1;
        match c {
            '*' => {
                while chars.get(i) == Some(&'*') {
                    i += 1;
                }
                source.push_str(if not_empty && only_stars { STAR_NOT_EMPTY } else { STAR });
                magic = true;
            }
            '?' => {
                source.push_str("[^/]");
                magic = true;
            }
            '[' if let Some(class) = parse_class(&chars, i - 1) => {
                source.push_str(&class.source);
                unicode |= class.unicode;
                magic |= class.magic;
                i += class.taken - 1;
            }
            _ => push_escaped(&mut source, c),
        }
    }
    (source, magic, unicode)
}
