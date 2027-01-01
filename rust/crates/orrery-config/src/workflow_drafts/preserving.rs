//! Changing one value of a YAML document and nothing beside it (#335).

use orrery_base::{Json, Result};
use orrery_yaml::{Document, Key, Node, Value, YamlMap};

use crate::refusals::invalid;

pub(super) fn map_at(document: &Document, path: &[Key]) -> Result<YamlMap> {
    match document.get_in(path) {
        Some(Node::Map(map)) => Ok(map),
        _ => {
            let path: Vec<String> = path.iter().map(ToString::to_string).collect();
            Err(invalid(format!("Expected a mapping at {}.", path.join("."))))
        }
    }
}

/// Set `key` on the mapping at `path` to `value`, touching only the YAML nodes whose value changes
/// (#335). Untouched keys and list items keep their comments, quoting and anchors; an alias whose value
/// is unchanged stays an alias. A change that would rewrite an anchored or aliased node is
/// refused rather than silently breaking the shared value: the person edits the YAML instead.
pub(super) fn set_preserving(document: &Document, path: &[Key], key: &str, value: &Json, what: &str) -> Result<()> {
    let parent = if path.is_empty() {
        match &document.contents {
            Node::Map(map) => map.clone(),
            _ => return Err(invalid("Expected a mapping at the top of the workflow.")),
        }
    } else {
        map_at(document, path)?
    };
    let value = Value::from(value);
    let existing = parent.get(key);
    if let Some(existing) = &existing
        && resolved(document, existing)? == value
    {
        return Ok(());
    }
    refuse_shared_path(document, path, what)?;
    let Some(existing) = existing else {
        return Ok(parent.set(key, document.create_node(value))?);
    };
    let next = merge_node(document, &existing, &value, what)?;
    if !next.is(&existing) {
        parent.set(key, next)?;
    }
    Ok(())
}

pub(super) fn delete_preserving(document: &Document, path: &[Key], key: &str, what: &str) -> Result<()> {
    let parent = if path.is_empty() {
        match &document.contents {
            Node::Map(map) => map.clone(),
            _ => return Ok(()),
        }
    } else {
        map_at(document, path)?
    };
    if !parent.has(key) {
        return Ok(());
    }
    refuse_shared_path(document, path, what)?;
    if let Some(existing) = parent.get(key) {
        refuse_if_shared(&existing, what)?;
    }
    parent.delete(key);
    Ok(())
}

/// The value of a node, or of what an alias stands for.
fn resolved(document: &Document, node: &Node) -> Result<Value> {
    match node {
        Node::Alias(alias) => match document.resolve(alias) {
            Some(source) => Ok(document.node_to_js(&source)?),
            None => Ok(Value::Undefined),
        },
        node => Ok(document.node_to_js(node)?),
    }
}

/// Refuse a capability edit when any YAML node enclosing the field is shared: an anchor on the
/// workflow, a graph or the step means another scope reads the same mapping, so changing it here
/// would change that scope too.
fn refuse_shared_path(document: &Document, path: &[Key], what: &str) -> Result<()> {
    let mut node = Some(document.contents.clone());
    let mut rest = path.iter();
    loop {
        if node.as_ref().is_some_and(is_shared) {
            return Err(invalid(format!(
                "{what} sit inside a YAML anchor or alias shared with another part of the file, so this change \
                 would alter that part too. Edit the workflow's YAML to change it."
            )));
        }
        let Some(key) = rest.next() else { return Ok(()) };
        node = match node {
            Some(Node::Map(map)) => map.get(key),
            Some(Node::Seq(seq)) => seq.get(key),
            _ => None,
        };
    }
}

fn merge_node(document: &Document, node: &Node, value: &Value, what: &str) -> Result<Node> {
    if resolved(document, node)? == *value {
        return Ok(node.clone());
    }
    // Only the node itself counts: its children are merged one by one.
    if is_shared(node) {
        return Err(shared(what));
    }
    match (node, value) {
        (Node::Map(map), Value::Object(fields)) => {
            let items = std::mem::take(&mut map.borrow_mut().items);
            let (kept, gone): (Vec<_>, Vec<_>) = items
                .into_iter()
                .partition(|item| item.key.as_string().is_some_and(|key| fields.contains_key(&key)));
            map.borrow_mut().items = kept;
            for item in gone {
                refuse_if_shared(&item.value, what)?;
            }
            for (key, field) in fields.iter() {
                match map.get(key).filter(Node::is_node) {
                    Some(child) => {
                        let merged = merge_node(document, &child, field, what)?;
                        if !merged.is(&child) {
                            map.set(key, merged)?;
                        }
                    }
                    None => map.set(key, document.create_node(field.clone()))?,
                }
            }
            Ok(node.clone())
        }
        (Node::Seq(seq), Value::Array(values)) => {
            let mut unused = seq.borrow().items.clone();
            let mut items = Vec::with_capacity(values.len());
            for value in values {
                let mut found = None;
                for (index, item) in unused.iter().enumerate() {
                    if item.is_node() && resolved(document, item)? == *value {
                        found = Some(index);
                        break;
                    }
                }
                items.push(match found {
                    Some(index) => unused.remove(index),
                    None => document.create_node(value.clone()),
                });
            }
            for item in &unused {
                refuse_if_shared(item, what)?;
            }
            seq.borrow_mut().items = items;
            Ok(node.clone())
        }
        (Node::Scalar(scalar), value) if !value.is_object_like() => {
            scalar.borrow_mut().value = value.clone();
            Ok(node.clone())
        }
        (_, value) => Ok(document.create_node(value.clone())),
    }
}

fn is_shared(node: &Node) -> bool {
    matches!(node, Node::Alias(_)) || node.anchor().is_some()
}

/// Refuse to rewrite or drop a node another part of the file shares: an alias, or a subtree
/// carrying an anchor.
fn refuse_if_shared(node: &Node, what: &str) -> Result<()> {
    fn any_shared(node: &Node) -> bool {
        is_shared(node)
            || match node {
                Node::Map(map) => {
                    let map = map.borrow();
                    map.items
                        .iter()
                        .any(|item| any_shared(&item.key) || any_shared(&item.value))
                }
                Node::Seq(seq) => seq.borrow().items.iter().any(any_shared),
                _ => false,
            }
    }
    if any_shared(node) { Err(shared(what)) } else { Ok(()) }
}

fn shared(what: &str) -> orrery_base::OrreryError {
    invalid(format!(
        "{what} use a YAML anchor or alias, so this change would alter a value shared elsewhere in the file. \
         Edit the workflow's YAML to change it."
    ))
}
