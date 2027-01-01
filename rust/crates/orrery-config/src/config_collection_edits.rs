//! Ordered tuple edits; source splices retain all bytes outside targeted YAML regions.

use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_js::json as js;
use orrery_js::string::trim;
use orrery_protocol::{ConfigEditIntent, ConfigEditPathItem};
use orrery_yaml::{Document, Key, Node, ParseOptions, Range, TokenType, YamlMap, YamlSeq};

fn refused() -> OrreryError {
    OrreryError::new(
        ErrorCode::ConfigInvalid,
        "This structured edit cannot preserve the document safely; retain the draft and use the raw editor.",
    )
}

fn refuse<T>() -> Result<T> {
    Err(refused())
}

pub(crate) const UNSAFE_KEYS: [&str; 3] = ["__proto__", "prototype", "constructor"];

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |newline| newline + 1)
}

fn splice(text: &str, from: usize, to: usize, next: &str) -> String {
    [&text[..from], next, &text[to..]].concat()
}

fn indent_text(text: &str, indent: usize) -> String {
    text.split('\n')
        .map(|line| {
            if line.is_empty() {
                String::new()
            } else {
                format!("{}{line}", " ".repeat(indent))
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn safe_value(value: &Json, depth: usize) -> Result<()> {
    if depth > 64 {
        return refuse();
    }
    match value {
        Json::Array(items) => items.iter().try_for_each(|child| safe_value(child, depth + 1)),
        Json::Object(map) => map.iter().try_for_each(|(key, child)| {
            if UNSAFE_KEYS.contains(&&**key) {
                return refuse();
            }
            safe_value(child, depth + 1)
        }),
        _ => Ok(()),
    }
}

fn range(node: &Node) -> Result<Range> {
    node.range().ok_or_else(refused)
}

/// Whether the key is a scalar, and the string it holds.
fn scalar_key(node: &Node) -> Option<Option<String>> {
    node.as_scalar().map(|_| node.as_string())
}

fn resolve(root: &Node, path: &[ConfigEditPathItem]) -> Result<Option<Node>> {
    let mut node = Some(root.clone());
    for key in path {
        let next = match (node.as_ref(), key) {
            (Some(Node::Map(map)), ConfigEditPathItem::String(key)) => {
                let map = map.borrow();
                let mut found = None;
                for pair in &map.items {
                    let Some(own) = scalar_key(&pair.key) else {
                        return refuse();
                    };
                    if own.as_deref() == Some("<<") {
                        return refuse();
                    }
                }
                for pair in &map.items {
                    if scalar_key(&pair.key).flatten().as_ref() == Some(key)
                        && found.replace(pair.value.clone()).is_some()
                    {
                        return refuse();
                    }
                }
                found
            }
            (Some(Node::Seq(list)), ConfigEditPathItem::Number(index)) => {
                let list = list.borrow();
                let Some(item) = usize::try_from(*index).ok().and_then(|index| list.items.get(index)) else {
                    return refuse();
                };
                Some(item.clone())
            }
            _ => return refuse(),
        };
        node = next.filter(|next| !next.is_nullish());
    }
    if matches!(node, Some(Node::Alias(_))) {
        return refuse();
    }
    Ok(node)
}

enum ListEdit<'a> {
    Remove(usize),
    Insert(usize, &'a Json),
    Move(usize, usize),
}

fn edit_sequence(text: &str, node: &YamlSeq, edit: &ListEdit<'_>) -> Result<String> {
    let whole = range(&Node::Seq(node.clone()))?;
    let (starts, indent) = {
        let list = node.borrow();
        let Some(source) = list.meta.src_token.as_ref() else {
            return refuse();
        };
        let count = source.item_count();
        if source.kind() != TokenType::BlockSeq || count != list.items.len() || count == 0 {
            return refuse();
        }
        let mut starts = Vec::with_capacity(count);
        for index in 0..count {
            let Some(first) = source.item_start(index).and_then(<[_]>::first) else {
                return refuse();
            };
            starts.push(line_start(text, first.offset));
        }
        (starts, source.indent().unwrap_or(0))
    };
    let end = whole[2];
    let mut chunks: Vec<String> = (0..starts.len())
        .map(|index| text[starts[index]..starts.get(index + 1).copied().unwrap_or(end)].to_owned())
        .collect();
    match *edit {
        ListEdit::Remove(index) => {
            if index >= chunks.len() {
                return refuse();
            }
            chunks.remove(index);
        }
        ListEdit::Insert(index, value) => {
            if index > chunks.len() {
                return refuse();
            }
            chunks.insert(index, indent_text(&orrery_yaml::stringify(&json!([value])), indent));
        }
        ListEdit::Move(from, to) => {
            if from >= chunks.len() || to >= chunks.len() {
                return refuse();
            }
            let moved = chunks.remove(from);
            chunks.insert(to, moved);
        }
    }
    // The last source chunk may end at EOF without a newline. Once moved/inserted
    // before another chunk it needs a boundary, otherwise YAML merges valid values.
    let last = chunks.len().saturating_sub(1);
    let mut replacement = String::new();
    for (index, chunk) in chunks.iter().enumerate() {
        replacement.push_str(chunk);
        if index < last && !chunk.ends_with('\n') {
            replacement.push('\n');
        }
    }
    if chunks.is_empty() {
        replacement = format!("{}[]\n", " ".repeat(indent));
    }
    if end == text.len() && !text.ends_with('\n') && replacement.ends_with('\n') {
        replacement.pop();
        if replacement.ends_with('\r') {
            replacement.pop();
        }
    }
    Ok(splice(text, starts[0], end, &replacement))
}

fn append_map(text: &str, node: &YamlMap, key: &str, value: &Json) -> Result<String> {
    let whole = range(&Node::Map(node.clone()))?;
    let map = node.borrow();
    let Some(source) = map.meta.src_token.as_ref() else {
        return refuse();
    };
    match source.kind() {
        TokenType::FlowCollection => {
            let Some(close) = source.end().iter().find(|token| token.kind == TokenType::FlowMapEnd) else {
                return refuse();
            };
            let before = &text[whole[0]..close.offset];
            let separator = if map.items.is_empty() || orrery_js::string::trim_end(before).ends_with(',') {
                ""
            } else {
                ", "
            };
            let added = format!("{separator}{}: {}", js::quote(key), js::stringify(value));
            Ok(splice(text, close.offset, close.offset, &added))
        }
        TokenType::BlockMap => {
            let end = whole[1];
            let added = indent_text(
                &orrery_yaml::stringify(&json!({ (key): value })),
                source.indent().unwrap_or(0),
            );
            let boundary = if end > 0 && !text[..end].ends_with('\n') {
                "\n"
            } else {
                ""
            };
            Ok(splice(text, end, end, &format!("{boundary}{added}")))
        }
        _ => refuse(),
    }
}

fn set_at(text: &str, root: &Node, path: &[ConfigEditPathItem], value: &Json) -> Result<String> {
    if let Some(existing) = resolve(root, path)? {
        if existing.as_scalar().is_none() {
            return refuse();
        }
        let [from, to, _] = range(&existing)?;
        // JSON scalar spelling is valid YAML and keeps inline/trailing comments outside the range.
        if value.is_object() || value.is_array() {
            return refuse();
        }
        return Ok(splice(text, from, to, &js::stringify(value)));
    }
    let Some((key, above)) = path.split_last() else {
        return refuse();
    };
    match (resolve(root, above)?, key) {
        (Some(Node::Map(parent)), ConfigEditPathItem::String(key)) => append_map(text, &parent, key, value),
        _ => refuse(),
    }
}

fn index_of(value: i64) -> Result<usize> {
    usize::try_from(value).map_err(|_| refused())
}

fn remove_at(text: &str, root: &Node, path: &[ConfigEditPathItem]) -> Result<String> {
    let Some((key, above)) = path.split_last() else {
        return refuse();
    };
    let (parent, key) = match (resolve(root, above)?, key) {
        (Some(Node::Seq(parent)), ConfigEditPathItem::Number(index)) => {
            return edit_sequence(text, &parent, &ListEdit::Remove(index_of(*index)?));
        }
        (Some(Node::Map(parent)), ConfigEditPathItem::String(key)) => (parent, key),
        _ => return refuse(),
    };
    let whole = range(&Node::Map(parent.clone()))?;
    let map = parent.borrow();
    let Some(source) = map
        .meta
        .src_token
        .as_ref()
        .filter(|token| token.kind() == TokenType::BlockMap)
    else {
        return refuse();
    };
    let own = |pair: &orrery_yaml::Pair| scalar_key(&pair.key).flatten();
    let Some(index) = map.items.iter().position(|pair| own(pair).as_ref() == Some(key)) else {
        return Ok(text.to_owned());
    };
    let first = |pair: &orrery_yaml::Pair| {
        pair.src_token
            .as_ref()
            .and_then(|item| item.start().first())
            .map(|token| token.offset)
    };
    let pair = &map.items[index];
    let key_at = range(&pair.key)?[0];
    let from = line_start(text, first(pair).unwrap_or(key_at));
    // First keys of a compact sequence map share the '-' line: refuse rather than deleting it.
    if !trim(text.get(from..key_at).unwrap_or("")).is_empty() {
        return refuse();
    }
    let to = match map.items.get(index + 1) {
        None => whole[2],
        Some(next) => match first(next) {
            Some(at) => at,
            None if next.key.as_scalar().is_some() => line_start(text, range(&next.key)?[0]),
            None => whole[2],
        },
    };
    // Empty mapping is present {}, not a missing parent or YAML null. Collection
    // header/leading comments and sibling bytes stay outside this pair's span.
    let replacement = if map.items.len() == 1 {
        let ending = if text[from..to].ends_with('\n') { "\n" } else { "" };
        format!("{}{{}}{ending}", " ".repeat(source.indent().unwrap_or(0)))
    } else {
        String::new()
    };
    Ok(splice(text, from, to, &replacement))
}

/// `[]` that an item goes into. Keeps collection-level inline comments on the header and grows a block
/// sequence so subsequent insert/move edits use the same source-preserving representation.
fn fill_empty(text: &str, node: &YamlSeq, value: &Json) -> Result<String> {
    let [from, to, end] = range(&Node::Seq(node.clone()))?;
    if text[from..to].contains('#') {
        return refuse();
    }
    let start = line_start(text, from);
    let indent = text[start..].bytes().take_while(|byte| *byte == b' ').count();
    if !trim(&text[start..from]).ends_with(':') {
        return refuse();
    }
    let tail = &text[to..end];
    let head = if tail.contains('#') { tail } else { "\n" };
    let items = indent_text(&orrery_yaml::stringify(&json!([value])), indent + 2);
    Ok(splice(text, from, end, &format!("{head}{items}")))
}

fn keys(path: &[ConfigEditPathItem]) -> Vec<Key> {
    path.iter()
        .map(|item| match item {
            ConfigEditPathItem::String(key) => Key::String(key.clone()),
            ConfigEditPathItem::Number(index) => Key::Number(*index as f64),
        })
        .collect()
}

fn apply(text: &str, edit: &ConfigEditIntent) -> Result<String> {
    let doc = Document::parse(
        text,
        ParseOptions {
            keep_source_tokens: true,
        },
    );
    if !doc.errors.is_empty() {
        return refuse();
    }
    let root = &doc.contents;
    match edit {
        ConfigEditIntent::Set(edit) => safe_value(&edit.value, 0)?,
        ConfigEditIntent::Insert(edit) => safe_value(&edit.value, 0)?,
        ConfigEditIntent::Remove(_) | ConfigEditIntent::Move(_) => {}
    }
    if root.is_nullish() {
        let (path, value) = match edit {
            ConfigEditIntent::Set(edit) => (&edit.path, edit.value.clone()),
            ConfigEditIntent::Insert(edit) if edit.index == 0 => (&edit.path, json!([edit.value])),
            _ => return refuse(),
        };
        // A list made here starts at its first entry; a later index would be filled up to.
        if path
            .iter()
            .any(|key| matches!(key, ConfigEditPathItem::Number(index) if *index != 0))
        {
            return refuse();
        }
        // Empty-document creation has no existing value/comment region to replace.
        let mut fresh = Document::parse("{}", ParseOptions::default());
        let value = fresh.create_node(value);
        fresh.set_in(&keys(path), value)?;
        let boundary = if text.is_empty() || text.ends_with('\n') {
            ""
        } else {
            "\n"
        };
        let made = orrery_yaml::stringify(&fresh.to_js()?.into_json());
        return Ok(format!("{text}{boundary}{made}"));
    }
    let (path, edit) = match edit {
        ConfigEditIntent::Set(edit) => return set_at(text, root, &edit.path, &edit.value),
        ConfigEditIntent::Remove(edit) => return remove_at(text, root, &edit.path),
        ConfigEditIntent::Insert(edit) => (&edit.path, ListEdit::Insert(index_of(edit.index)?, &edit.value)),
        ConfigEditIntent::Move(edit) => (&edit.path, ListEdit::Move(index_of(edit.from)?, index_of(edit.to)?)),
    };
    match (resolve(root, path)?, edit) {
        (None, ListEdit::Insert(0, value)) => set_at(text, root, path, &json!([value])),
        (Some(Node::Seq(list)), ListEdit::Insert(0, value)) if list.borrow().items.is_empty() => {
            fill_empty(text, &list, value)
        }
        (Some(Node::Seq(list)), edit) => edit_sequence(text, &list, &edit),
        _ => refuse(),
    }
}

/// What `ConfigEditIntentSchema` asks of an edit beyond its type.
fn well_formed(edit: &ConfigEditIntent) -> bool {
    let path = match edit {
        ConfigEditIntent::Set(edit) => &edit.path,
        ConfigEditIntent::Remove(edit) => &edit.path,
        ConfigEditIntent::Insert(edit) => &edit.path,
        ConfigEditIntent::Move(edit) => &edit.path,
    };
    (1..=64).contains(&path.len())
        && path.iter().all(|item| match item {
            ConfigEditPathItem::String(key) => !key.is_empty() && !UNSAFE_KEYS.contains(&&**key),
            ConfigEditPathItem::Number(index) => *index >= 0,
        })
}

pub fn lower_config_edits(text: &str, edits: &[ConfigEditIntent]) -> Result<String> {
    let mut candidate = text.to_owned();
    for edit in edits {
        if !well_formed(edit) {
            return refuse();
        }
        candidate = apply(&candidate, edit)?;
    }
    if !Document::parse(&candidate, ParseOptions::default()).errors.is_empty() {
        return refuse();
    }
    Ok(candidate)
}

#[cfg(test)]
mod tests;
