//! Hooks (#1950, experimental flag `hooks`; docs/hooks.md): canonical JSON, the one serialization of
//! a hook document: the bytes of an envelope, so the same envelope is always the same bytes and its
//! byte bound is measured on exactly what a hook receives, and the document a hook's trust hash is
//! computed over (#1933). Object keys are sorted by UTF-16 code unit, there is no whitespace and
//! arrays keep their order. TypeScript also refuses what JSON cannot hold exactly; a `Json` value
//! cannot hold any of it.

use orrery_base::Json;
use orrery_js::{json, string};

/// `value` as canonical JSON.
pub fn canonical_hook_json(value: &Json) -> String {
    let mut out = String::new();
    write(value, &mut out);
    out
}

fn write(value: &Json, out: &mut String) {
    match value {
        Json::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write(item, out);
            }
            out.push(']');
        }
        Json::Object(object) => {
            let mut entries: Vec<_> = object.iter().collect();
            entries.sort_by(|(a, _), (b, _)| string::compare(a, b));
            out.push('{');
            for (index, (key, item)) in entries.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&json::quote(key));
                out.push(':');
                write(item, out);
            }
            out.push('}');
        }
        scalar => out.push_str(&json::stringify(scalar)),
    }
}
