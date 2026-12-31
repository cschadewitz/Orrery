//! `%YAML` and `%TAG` lines, and the tag names they change (`doc/directives.js`).

use crate::error::ErrorPos;
use crate::nodes::Node;
use crate::schema::{PREFIX, Version};
use crate::value::{Object, Value};
use crate::visit::visit;
use orrery_js::string::{is_space, trim};
use std::borrow::Cow;
use std::collections::HashSet;

#[derive(Clone, Debug)]
pub(crate) struct Directives {
    /// The directives-end/doc-start marker `---`. When false, a marker may still be
    /// included in the document's stringified representation.
    pub doc_start: bool,
    /// The doc-end marker `...`.
    pub doc_end: bool,
    pub explicit: bool,
    pub version: Version,
    /// Handles and prefixes, in the order of a JavaScript object's keys.
    tags: Object,
    at_next_document: bool,
}

/// A complaint about a directive: how far into the line, the message, and whether it is a warning.
pub(crate) type Complaint = (usize, String, bool);

fn default_tags() -> Object {
    Object::from_iter([("!!", PREFIX)])
}

impl Directives {
    pub fn new(version: Version) -> Self {
        Self {
            doc_start: false,
            doc_end: false,
            explicit: false,
            version,
            tags: default_tags(),
            at_next_document: false,
        }
    }

    /// During parsing, get a Directives instance for the current document and
    /// update the stream state according to the current version's spec.
    pub fn at_document(&mut self) -> Self {
        let res = Self {
            doc_start: false,
            doc_end: false,
            at_next_document: false,
            ..self.clone()
        };
        match self.version {
            Version::V1_1 => self.at_next_document = true,
            Version::V1_2 => {
                self.at_next_document = false;
                self.explicit = false;
                self.tags = default_tags();
            }
        }
        res
    }

    pub fn add(&mut self, line: &str) -> Option<Complaint> {
        if self.at_next_document {
            self.explicit = false;
            self.version = Version::V1_1;
            self.tags = default_tags();
            self.at_next_document = false;
        }
        let mut parts = trim(line).split([' ', '\t']).filter(|part| !part.is_empty());
        let name = parts.next().unwrap_or("");
        let parts: Vec<&str> = parts.collect();
        match name {
            "%TAG" => {
                if let [handle, prefix, ..] = parts[..]
                    && handle != "__proto__"
                {
                    self.tags.insert(handle, prefix);
                }
                (parts.len() != 2).then(|| (0, "%TAG directive should contain exactly two parts".to_owned(), false))
            }
            "%YAML" => {
                self.explicit = true;
                let [version] = parts[..] else {
                    return Some((0, "%YAML directive should contain exactly one part".to_owned(), false));
                };
                self.version = match version {
                    "1.1" => Version::V1_1,
                    "1.2" => Version::V1_2,
                    _ => {
                        let is_number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
                        let is_valid = version
                            .split_once('.')
                            .is_some_and(|(major, minor)| is_number(major) && is_number(minor));
                        return Some((6, format!("Unsupported YAML version {version}"), is_valid));
                    }
                };
                None
            }
            _ => Some((0, format!("Unknown directive {name}"), true)),
        }
    }

    /// Resolves a tag, matching handles to those defined in %TAG directives.
    ///
    /// Gives the resolved tag, which may also be the non-specific tag `!` or a
    /// `!local` tag, or `None` if unresolvable.
    pub fn tag_name(&self, source: &str, mut on_error: impl FnMut(String)) -> Option<String> {
        if source == "!" {
            return Some(source.to_owned()); // non-specific tag
        }
        if !source.starts_with('!') {
            on_error(format!("Not a valid tag: {source}"));
            return None;
        }
        if source[1..].starts_with('<') {
            let mut verbatim = source[2..].chars();
            verbatim.next_back();
            let verbatim = verbatim.as_str();
            if verbatim == "!" || verbatim == "!!" {
                on_error(format!("Verbatim tags aren't resolved, so {source} is invalid."));
                return None;
            }
            if !source.ends_with('>') {
                on_error("Verbatim tags must end with a >".to_owned());
            }
            return Some(verbatim.to_owned());
        }
        let (handle, suffix) = source.split_at(source.rfind('!').map_or(0, |at| at + 1));
        if suffix.is_empty() {
            on_error(format!("The {source} tag has no suffix"));
        }
        if let Some(prefix) = self.tags.get(handle).and_then(Value::as_str) {
            return match orrery_js::uri::decode_component(suffix) {
                Some(suffix) => Some(format!("{prefix}{suffix}")),
                None => {
                    on_error("URIError: URI malformed".to_owned());
                    None
                }
            };
        }
        if handle == "!" {
            return Some(source.to_owned()); // local tag
        }
        on_error(format!("Could not resolve tag: {source}"));
        None
    }

    fn entries(&self) -> impl Iterator<Item = (&str, &str)> {
        self.tags
            .iter()
            .filter_map(|(handle, prefix)| Some((handle.as_str(), prefix.as_str()?)))
    }

    /// Given a fully resolved tag, returns its printable string form,
    /// taking into account current tag prefixes and defaults.
    pub fn tag_string(&self, tag: &str) -> String {
        for (handle, prefix) in self.entries() {
            if let Some(rest) = tag.strip_prefix(prefix) {
                return format!("{handle}{}", escape_tag_name(rest));
            }
        }
        if tag.starts_with('!') {
            tag.to_owned()
        } else {
            format!("!<{tag}>")
        }
    }

    /// The lines for the start of a document with this content.
    pub fn stringify(&self, contents: &Node) -> String {
        let mut lines = Vec::new();
        if self.explicit {
            lines.push(format!("%YAML {}", self.version.as_str()));
        }
        let mut names = HashSet::new();
        if self
            .entries()
            .any(|(handle, prefix)| handle != "!!" || prefix != PREFIX)
            && contents.is_node()
        {
            visit(contents, &mut |node| {
                if let Some(tag) = node.meta().and_then(|meta| meta.tag.clone()) {
                    names.insert(tag);
                }
            });
        }
        for (handle, prefix) in self.entries() {
            if handle == "!!" && prefix == PREFIX {
                continue;
            }
            if names.iter().any(|name| name.starts_with(prefix)) {
                lines.push(format!("%TAG {handle} {prefix}"));
            }
        }
        lines.join("\n")
    }
}

fn escape_tag_name(name: &str) -> Cow<'_, str> {
    if !name.contains(['!', ',', '[', ']', '{', '}']) {
        return name.into();
    }
    let mut out = String::with_capacity(name.len() + 8);
    for c in name.chars() {
        match c {
            '!' => out.push_str("%21"),
            ',' => out.push_str("%2C"),
            '[' => out.push_str("%5B"),
            ']' => out.push_str("%5D"),
            '{' => out.push_str("%7B"),
            '}' => out.push_str("%7D"),
            c => out.push(c),
        }
    }
    out.into()
}

/// Where a complaint about a directive points: its end stays the end of the line.
pub(crate) fn complaint_pos(offset: usize, len: usize, relative: usize) -> ErrorPos {
    ErrorPos::range(offset + relative, offset + len)
}

/// `/[\x00-\x19\s,[\]{}]/`: what an anchor's name cannot have.
pub(crate) fn is_not_anchor_char(c: char) -> bool {
    c <= '\u{19}' || is_space(c) || matches!(c, ',' | '[' | ']' | '{' | '}')
}
