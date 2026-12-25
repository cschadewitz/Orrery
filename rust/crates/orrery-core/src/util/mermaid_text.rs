//! Text in a Mermaid flowchart (#1315): the one place user-authored labels, conditions, node ids
//! and titles are written into an exported diagram, so that what a person typed is shown as text
//! and never read as Mermaid syntax.
//!
//! - Label text goes inside a double-quoted Mermaid string. Letters, digits, spaces and plain
//!   punctuation are kept as they are; every other character becomes Mermaid's numeric entity code
//!   (`#35;` for `#`), which Mermaid turns back into that character when it draws the label. A line
//!   break becomes `<br/>`, the only markup this writes.
//! - A node id is kept when Mermaid reads it as a plain id, and is otherwise given a stable
//!   stand-in.
//! - A title is written as a YAML double-quoted scalar when it is not a plain one.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::hash::Hash;

use orrery_js::regexp;
use orrery_js::string::{is_space, units};

fn letter_or_number(c: char) -> bool {
    // By the version of Unicode that Node knows, which is newer than the one of the `regex` crate.
    c.is_ascii_alphanumeric() || (!c.is_ascii() && regexp!(r"^[\p{L}\p{N}]$", "u").test(c.encode_utf8(&mut [0; 4])))
}

/// Characters a quoted Mermaid string keeps as they are. Everything else is an entity code.
fn plain(c: char) -> bool {
    " .,:!?'()[]{}+-*/=_@$^~".contains(c) || letter_or_number(c)
}

/// The code of `c`, which may stand in for half of a surrogate pair.
fn code_point(c: char) -> u32 {
    match units(c.encode_utf8(&mut [0; 4]))[..] {
        [unit] => unit.into(),
        _ => c.into(),
    }
}

/// The inside of a quoted Mermaid string that shows `text`: no `"`, no `#…;`, no markup but `<br/>`.
pub fn mermaid_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\n' || c == '\r' {
            if c == '\r' {
                chars.next_if_eq(&'\n');
            }
            out.push_str("<br/>");
        } else if plain(c) {
            out.push(c);
        } else {
            let _ = write!(out, "#{};", code_point(c));
        }
    }
    out
}

/// `text` as a quoted Mermaid string, for a node shape or an edge label.
pub fn mermaid_string(text: &str) -> String {
    format!("\"{}\"", mermaid_text(text))
}

/// Words a flowchart reads as its own syntax, in any case, so never as a node id.
const RESERVED: [&str; 14] = [
    "end",
    "graph",
    "flowchart",
    "subgraph",
    "direction",
    "style",
    "linkstyle",
    "class",
    "classdef",
    "click",
    "call",
    "href",
    "default",
    "interpolate",
];

fn word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Whether Mermaid reads `id` as a plain node id: word characters, single hyphens between them
/// (never two, which start an arrow, and never at either end), not starting with a hyphen-led
/// arrow head, and not a keyword.
fn plain_id(id: &str) -> bool {
    let arrow_head = matches!(id.as_bytes(), [b'o' | b'O' | b'x' | b'X', b'-', ..]);
    id.split('-').all(|part| !part.is_empty() && part.chars().all(word))
        && !arrow_head
        && !RESERVED.contains(&id.to_ascii_lowercase().as_str())
}

/// Node ids for one diagram: see [`mermaid_ids`] and [`mermaid_keyed_ids`].
pub struct MermaidIds<K> {
    used: HashSet<String>,
    given: HashMap<K, String>,
}

impl<K: Eq + Hash + Clone> MermaidIds<K> {
    /// The node id of `key`, which would like `wanted`. The same key always gets the same answer.
    pub fn id(&mut self, key: &K, wanted: &str) -> String {
        if let Some(seen) = self.given.get(key) {
            return seen.clone();
        }
        let mut out = wanted.to_owned();
        if !plain_id(wanted) || self.used.contains(wanted) {
            let mut base = String::with_capacity(wanted.len() + 2);
            for c in wanted.chars() {
                if word(c) {
                    base.push(c);
                } else {
                    // One `_` for each UTF-16 unit, as the TypeScript replaces them.
                    base.extend(std::iter::repeat_n('_', units(c.encode_utf8(&mut [0; 4])).len()));
                }
            }
            if base.is_empty() {
                base.push_str("node");
            }
            base.push_str("_n");
            out.clone_from(&base);
            let mut i = 2;
            while self.used.contains(&out) || !plain_id(&out) {
                out = format!("{base}{i}");
                i += 1;
            }
        }
        self.used.insert(out.clone());
        self.given.insert(key.clone(), out.clone());
        out
    }
}

/// Node ids for a diagram: each id maps to itself when Mermaid reads it as a plain id, and
/// otherwise to a stand-in made of word characters that no other node uses.
pub fn mermaid_ids<'a>(ids: impl IntoIterator<Item = &'a str>) -> MermaidIds<String> {
    mermaid_keyed_ids(ids.into_iter().map(|id| (id.to_owned(), id.to_owned())))
}

/// Node ids for a diagram whose nodes come from more than one kind of thing (#1459), so two
/// different nodes can want the same id. Each entry is a node's own key and the id it would like.
/// Every key gets a different node id: the id it would like when Mermaid reads that as a plain id
/// and no node listed earlier wants it, and otherwise a stand-in made of word characters that no
/// other node uses.
pub fn mermaid_keyed_ids<K: Eq + Hash + Clone>(entries: impl IntoIterator<Item = (K, String)>) -> MermaidIds<K> {
    let known: Vec<(K, String)> = entries.into_iter().collect();
    let mut ids = MermaidIds {
        used: HashSet::new(),
        given: HashMap::new(),
    };
    // Plain ids first, so a stand-in never takes an id a node already has; the first key to want
    // one gets it.
    for (key, wanted) in &known {
        if plain_id(wanted) && !ids.used.contains(wanted) {
            ids.id(key, wanted);
        }
    }
    for (key, wanted) in &known {
        ids.id(key, wanted);
    }
    ids
}

/// A diagram title for the `title:` line of Mermaid's front matter: plain text as it is, anything
/// else quoted.
pub fn mermaid_title(title: &str) -> String {
    let one_line = join_lines(title);
    let plain = one_line.starts_with(letter_or_number)
        && one_line.chars().all(|c| letter_or_number(c) || " .,()/+_-".contains(c))
        && !one_line.ends_with(' ');
    if plain {
        one_line
    } else {
        orrery_js::json::quote(&one_line)
    }
}

/// `text` on one line: each line break, with the white space around it, becomes one space. A
/// single pass, so its work is linear in `text` even for long runs of white space.
fn join_lines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(['\n', '\r']) {
        out.push_str(&rest[..at]);
        out.truncate(out.trim_end_matches(is_space).len());
        out.push(' ');
        rest = rest[at..].trim_start_matches(is_space);
    }
    out.push_str(rest);
    out
}
