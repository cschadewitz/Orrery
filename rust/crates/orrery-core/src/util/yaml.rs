//! The two calls of the `yaml` package this crate needs.

use std::collections::HashMap;
use std::rc::Rc;

use orrery_base::OrreryError;
use orrery_yaml::{Alias, AliasData, Document, Node};
use serde_json::Value;

use crate::expr::JsValue;

/// `parse(text)`.
pub fn parse(text: &str) -> Result<Value, OrreryError> {
    orrery_yaml::parse(text)
}

/// `stringify(value).trimEnd()`.
pub(crate) fn stringify(value: &Value) -> String {
    trimmed(orrery_yaml::stringify(value))
}

/// [`stringify`] as templates show an object or an array: `undefined` is left out of an object and is
/// `null` in an array, and an object that occurs again is written as an alias of the first (`&a1` and
/// `*a1`).
pub(crate) fn stringify_value(value: &JsValue) -> String {
    let mut document = Document::new(Value::Null);
    let contents = Writer::default().node(&document, value);
    let written = document.set_in(&[], contents).and_then(|()| document.write());
    match written {
        Ok(text) => trimmed(text),
        // The writer's errors are about tags, sets and aliases of nothing, and there are none.
        Err(error) => unreachable!("a value could not be written as YAML: {error}"),
    }
}

fn trimmed(mut text: String) -> String {
    text.truncate(orrery_js::string::trim_end(&text).len());
    text
}

#[derive(Default)]
struct Writer {
    /// The node of each array and object written so far, by its address.
    written: HashMap<*const (), Node>,
    anchors: usize,
}

impl Writer {
    fn node(&mut self, document: &Document, value: &JsValue) -> Node {
        let address: *const () = match value {
            JsValue::Array(items) => Rc::as_ptr(items).cast(),
            JsValue::Object(entries) => Rc::as_ptr(entries).cast(),
            // JSON has no NaN, no infinities and no -0.
            JsValue::Number(number) => return document.create_node(orrery_yaml::Value::Number(*number)),
            scalar => return document.create_node(scalar.to_json().unwrap_or(Value::Null)),
        };
        if let Some(node) = self.written.get(&address) {
            let source = node.anchor().unwrap_or_else(|| {
                self.anchors += 1;
                let name = format!("a{}", self.anchors);
                if let Some(mut meta) = node.meta_mut() {
                    meta.anchor = Some(name.clone());
                }
                name
            });
            return Alias::new(AliasData {
                source,
                ..AliasData::default()
            })
            .into();
        }
        let empty = if matches!(value, JsValue::Array(_)) {
            Value::Array(Vec::new())
        } else {
            Value::Object(serde_json::Map::new())
        };
        let node = document.create_node(empty);
        self.written.insert(address, node.clone());
        match (value, &node) {
            (JsValue::Array(items), Node::Seq(seq)) => {
                for item in items.iter() {
                    let item = self.node(document, item);
                    seq.borrow_mut().items.push(item);
                }
            }
            (JsValue::Object(_), Node::Map(map)) => {
                for (key, value) in value.entries() {
                    if matches!(value, JsValue::Undefined) {
                        continue;
                    }
                    let mut pair = document.create_pair(&*key, Value::Null);
                    pair.value = self.node(document, &value);
                    map.borrow_mut().items.push(pair);
                }
            }
            _ => {}
        }
        node
    }
}
