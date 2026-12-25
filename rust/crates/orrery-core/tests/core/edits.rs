//! For vectors whose cases are a file and what to change in it (rust/vectors/core/edits.mjs).

use std::collections::HashMap;

use orrery_core::workflow::parse_workflow_document;
use orrery_js::json;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::support::repo_file;

/// A file and what to change in it.
#[derive(Deserialize)]
pub struct From {
    /// Without one, an empty document.
    pub file: Option<String>,
    /// A path, and the value to put there. Without one, what is there goes.
    #[serde(default)]
    pub edits: Vec<Vec<Value>>,
}

/// The files read so far.
#[derive(Default)]
pub struct Documents(HashMap<String, Value>);

impl Documents {
    pub fn document(&mut self, from: &From) -> Value {
        let mut document = match &from.file {
            None => json!({}),
            Some(file) => {
                let document = self.0.entry(file.clone());
                let read = || parse_workflow_document(&repo_file(file), file).unwrap();
                document.or_insert_with(read).clone()
            }
        };
        for edit in &from.edits {
            apply(&mut document, edit[0].as_array().unwrap(), edit.get(1));
        }
        document
    }
}

/// `edited` of the recorder.
fn apply(document: &mut Value, path: &[Value], value: Option<&Value>) {
    let (last, above) = path.split_last().unwrap();
    let mut at = document;
    for key in above {
        let below = match (at, key) {
            (Value::Array(items), Value::Number(index)) => items.get_mut(index.as_u64().unwrap() as usize),
            (Value::Object(fields), key) => fields.get_mut(key.as_str().unwrap_or(&key.to_string())),
            _ => None,
        };
        match below {
            Some(below) => at = below,
            None => return,
        }
    }
    match (at, value) {
        (Value::Array(items), value) => {
            // JavaScript sets a property of the list, which no reader of the document sees.
            let Some(index) = last.as_u64() else { return };
            let index = index as usize;
            match value {
                Some(value) if index < items.len() => items[index] = value.clone(),
                Some(value) => items.push(value.clone()),
                None if index < items.len() => {
                    items.remove(index);
                }
                None => {}
            }
        }
        (Value::Object(fields), value) => {
            let key = last.as_str().map_or_else(|| last.to_string(), str::to_owned);
            match value {
                Some(value) => {
                    fields.insert(key, value.clone());
                    json::order_index_keys(fields);
                }
                None => {
                    fields.shift_remove(&key);
                }
            }
        }
        _ => {}
    }
}
