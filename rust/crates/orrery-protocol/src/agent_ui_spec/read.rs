//! The strict schemas of a view spec (`UiReadSpecSchema`) and of a binding's params, with the issue each
//! thing that does not fit makes. The order and wording are those of the TypeScript, whose Zod schemas
//! decide them.

use indexmap::IndexMap;
use orrery_js::regexp::RegExp;
use orrery_js::string;
use serde_json::{Map, Value};

use super::{Issues, UiSpecIssueCode as Code, at_key, show};
use crate::agent_ui_catalog::{
    UI_FIELD_NAME_PATTERN, UI_ID_PATTERN, UI_REF_ID_PATTERN, UI_SOURCE_PATTERN, UiDataSourceDefinition, UiProp,
    UiPropSchema, ui_component,
};
use crate::agent_ui_limits::{UI_LIMITS, UiTextProblem, ui_text_problem};
use crate::generated::agent_ui_spec::UI_PLACEHOLDER_KIND;

const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

struct Reader<'a> {
    issues: &'a mut Issues,
    /// The code of an issue that has none of its own: a binding's params get one for themselves.
    fallback: Code,
}

/// What is wrong with a value of the wrong type, as Zod says it.
fn wrong_type(expected: &str, value: Option<&Value>) -> String {
    let received = match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    };
    format!("Invalid input: expected {expected}, received {received}")
}

fn text_problem_code(problem: UiTextProblem) -> Code {
    match problem {
        UiTextProblem::ForbiddenCharacter => Code::ForbiddenCharacter,
        UiTextProblem::NotNfc => Code::NotNfc,
        UiTextProblem::Untrimmed => Code::Untrimmed,
        UiTextProblem::TooManyLines => Code::TooManyLines,
    }
}

fn id_pattern() -> &'static RegExp {
    orrery_js::regexp!(UI_ID_PATTERN)
}

impl Reader<'_> {
    fn wrong(&mut self, path: &str, message: &str) {
        self.issues.add(path, self.fallback, message);
    }

    fn wrong_type(&mut self, path: &str, expected: &str, value: Option<&Value>) {
        self.wrong(path, &wrong_type(expected, value));
    }

    /// The keys of a strict object that nothing names.
    fn unknown_keys(&mut self, fields: &Map<String, Value>, known: impl Fn(&str) -> bool, path: &str) {
        for key in fields.keys().filter(|key| !known(key)) {
            let message = format!("{} is not a key here; a spec has no pass-through keys", show(key));
            self.issues.add(&at_key(path, key), Code::UnknownKey, &message);
        }
    }

    fn patterned(&mut self, pattern: &RegExp, said: &str, value: Option<&Value>, path: &str) {
        match value {
            Some(Value::String(text)) if pattern.test(text) => {}
            Some(Value::String(_)) => self.wrong(path, said),
            _ => self.wrong_type(path, "string", value),
        }
    }

    /// `z.number().int().min(min)`, and `.max(max)` when there is one.
    fn integer(&mut self, min: i64, max: Option<i64>, value: Option<&Value>, path: &str) {
        let Some(number) = value.and_then(Value::as_f64) else {
            return self.wrong_type(path, "number", value);
        };
        if !orrery_js::number::is_integer(number) {
            return self.wrong_type(path, "int", value);
        }
        for (least, most) in [(-MAX_SAFE_INTEGER, Some(MAX_SAFE_INTEGER)), (min, max)] {
            if number < least as f64 {
                self.wrong(path, &format!("at least {least}"));
            }
            if let Some(most) = most
                && number > most as f64
            {
                self.wrong(path, &format!("at most {most}"));
            }
        }
    }

    fn one_of(&mut self, values: &[&str], value: Option<&Value>, path: &str) -> bool {
        if let Some(Value::String(text)) = value
            && values.contains(&text.as_str())
        {
            return true;
        }
        let options: Vec<String> = values.iter().map(|value| format!("\"{value}\"")).collect();
        self.wrong(path, &format!("Invalid option: expected one of {}", options.join("|")));
        false
    }

    /// `.min(min).max(max)` of a string or an array. Zod checks the length of whatever value has one, of
    /// the right type or not, and says it in that value's words.
    fn length(&mut self, min: i64, max: i64, value: Option<&Value>, path: &str) {
        match value {
            Some(Value::String(text)) => {
                let length = string::code_point_len(text) as i64;
                if length < min {
                    self.wrong(path, "must not be empty");
                }
                if length > max {
                    self.issues
                        .add(path, Code::TooLong, &format!("at most {max} characters"));
                }
            }
            Some(Value::Array(items)) => {
                if (items.len() as i64) < min {
                    self.wrong(path, &format!("needs at least {min}"));
                }
                if items.len() as i64 > max {
                    self.issues
                        .add(path, Code::TooManyItems, &format!("at most {max} items"));
                }
            }
            Some(Value::Object(fields)) => {
                let length = match fields.get("length") {
                    None => return,
                    Some(Value::Null) => 0.0,
                    Some(Value::Bool(yes)) => f64::from(u8::from(*yes)),
                    Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
                    Some(Value::String(text)) => orrery_js::number::from_string(text),
                    Some(Value::Array(_) | Value::Object(_)) => f64::NAN,
                };
                // A length that is no number is outside every bound.
                if length.is_nan() || length < min as f64 {
                    self.wrong(path, &format!("at least {min}"));
                }
                if length.is_nan() || length > max as f64 {
                    self.wrong(path, &format!("at most {max}"));
                }
            }
            None | Some(Value::Null | Value::Bool(_) | Value::Number(_)) => {}
        }
    }

    /// The items of an array of at most `max`. One with more is refused for that alone, its items unread.
    fn items<'v>(&mut self, max: i64, value: Option<&'v Value>, path: &str) -> &'v [Value] {
        match value {
            Some(Value::Array(items)) if items.len() as i64 <= max => return items,
            Some(Value::Array(_)) => {}
            _ => self.wrong_type(path, "array", value),
        }
        &[]
    }

    fn prop(&mut self, schema: &UiPropSchema, value: Option<&Value>, path: &str) {
        match schema {
            UiPropSchema::Text { max, multiline } => {
                let Some(Value::String(text)) = value else {
                    self.wrong_type(path, "string", value);
                    return self.length(1, *max, value, path);
                };
                self.length(1, *max, value, path);
                if let Some(problem) = ui_text_problem(text, *multiline) {
                    self.issues.add(path, text_problem_code(problem), problem.message());
                }
            }
            UiPropSchema::Id => self.patterned(
                id_pattern(),
                "an id: a letter, then letters, digits, _ or -",
                value,
                path,
            ),
            UiPropSchema::FieldName => self.patterned(
                orrery_js::regexp!(UI_FIELD_NAME_PATTERN),
                "a field name from the binding's data source",
                value,
                path,
            ),
            UiPropSchema::RefId => self.patterned(
                orrery_js::regexp!(UI_REF_ID_PATTERN),
                "an id: letters, digits and . _ : -, at most 200 characters",
                value,
                path,
            ),
            UiPropSchema::Boolean => {
                if !matches!(value, Some(Value::Bool(_))) {
                    self.wrong_type(path, "boolean", value);
                }
            }
            UiPropSchema::Integer { min, max } => self.integer(*min, Some(*max), value, path),
            UiPropSchema::OneOf(values) => {
                self.one_of(values, value, path);
            }
            UiPropSchema::OneOrMore(values) => {
                let items = self.items(UI_LIMITS.filter_values, value, path);
                let mut known = true;
                for (index, item) in items.iter().enumerate() {
                    known &= self.one_of(values, Some(item), &format!("{path}[{index}]"));
                }
                self.length(1, UI_LIMITS.filter_values, value, path);
                let repeats = items.iter().enumerate().any(|(at, item)| items[..at].contains(item));
                if known && repeats {
                    self.wrong(path, "lists a value twice");
                }
            }
            UiPropSchema::Array { items: item, min, max } => {
                for (index, value) in self.items(*max, value, path).iter().enumerate() {
                    self.prop(item, Some(value), &format!("{path}[{index}]"));
                }
                self.length(*min, *max, value, path);
            }
            UiPropSchema::Object(props) => {
                let Some(Value::Object(fields)) = value else {
                    return self.wrong_type(path, "object", value);
                };
                self.props(props, fields, path);
                self.unknown_keys(fields, |key| props.iter().any(|prop| prop.name == key), path);
            }
        }
    }

    fn props(&mut self, props: &[UiProp], fields: &Map<String, Value>, path: &str) {
        for prop in props {
            let value = fields.get(prop.name);
            if prop.required || value.is_some() {
                self.prop(&prop.schema, value, &at_key(path, prop.name));
            }
        }
    }

    fn node(&mut self, value: Option<&Value>, path: &str) {
        let Some(Value::Object(fields)) = value else {
            return self.wrong_type(path, "object", value);
        };
        let kind = fields.get("kind").and_then(Value::as_str);
        if kind == Some(UI_PLACEHOLDER_KIND) {
            // The validator made it: only its id is the spec's own.
            return self.prop(&UiPropSchema::Id, fields.get("id"), &at_key(path, "id"));
        }
        let Some(component) = kind.and_then(ui_component) else {
            return self.wrong(&at_key(path, "kind"), "does not fit any form this key takes");
        };
        self.prop(&UiPropSchema::Id, fields.get("id"), &at_key(path, "id"));
        self.props(component.props, fields, path);
        if component.children {
            let path = at_key(path, "children");
            let children = fields.get("children");
            for (index, child) in self.items(UI_LIMITS.nodes, children, &path).iter().enumerate() {
                self.node(Some(child), &format!("{path}[{index}]"));
            }
            self.length(1, UI_LIMITS.nodes, children, &path);
        }
        let known = |key: &str| {
            matches!(key, "id" | "kind")
                || (component.children && key == "children")
                || component.props.iter().any(|prop| prop.name == key)
        };
        self.unknown_keys(fields, known, path);
    }

    fn binding(&mut self, value: &Value, path: &str) {
        let Value::Object(fields) = value else {
            return self.wrong_type(path, "object", Some(value));
        };
        self.patterned(
            &UI_SOURCE_PATTERN,
            "a data source id from the catalog",
            fields.get("source"),
            &at_key(path, "source"),
        );
        if let Some(params) = fields.get("params")
            && !params.is_object()
        {
            self.wrong_type(&at_key(path, "params"), "record", Some(params));
        }
        if let Some(limit) = fields.get("limit") {
            self.integer(1, Some(UI_LIMITS.rows), Some(limit), &at_key(path, "limit"));
        }
        self.unknown_keys(fields, |key| matches!(key, "source" | "params" | "limit"), path);
    }
}

/// A spec's shape. The limits that span the whole spec, the catalog checks on bindings and fields, and
/// the version rules are the validator's.
pub(super) fn envelope(fields: &Map<String, Value>, issues: &mut Issues) {
    let mut reader = Reader {
        issues,
        fallback: Code::Invalid,
    };
    match fields.get("spec") {
        Some(Value::Object(version)) => {
            for part in ["major", "minor"] {
                reader.integer(0, None, version.get(part), &at_key("spec", part));
            }
            reader.unknown_keys(version, |key| matches!(key, "major" | "minor"), "spec");
        }
        value => reader.wrong_type("spec", "object", value),
    }
    let title = UiPropSchema::Text {
        max: UI_LIMITS.title_chars,
        multiline: false,
    };
    reader.prop(&title, fields.get("title"), "title");
    let summary = UiPropSchema::Text {
        max: UI_LIMITS.summary_chars,
        multiline: false,
    };
    if let Some(value) = fields.get("summary") {
        reader.prop(&summary, Some(value), "summary");
    }
    match fields.get("data") {
        Some(Value::Object(data)) => {
            for (id, binding) in data {
                let path = at_key("data", id);
                if id_pattern().test(id) {
                    reader.binding(binding, &path);
                } else {
                    reader.wrong(&path, "is not a valid id: a letter, then letters, digits, _ or -");
                }
            }
        }
        value => reader.wrong_type("data", "record", value),
    }
    reader.node(fields.get("root"), "root");
    let known = |key: &str| matches!(key, "spec" | "title" | "summary" | "data" | "root");
    reader.unknown_keys(fields, known, "");
}

/// A binding's params against its source's schema.
pub(super) fn params(
    source: &UiDataSourceDefinition,
    params: Option<&IndexMap<String, Value>>,
    path: &str,
    issues: &mut Issues,
) {
    let mut reader = Reader {
        issues,
        fallback: Code::InvalidParams,
    };
    let fields: Map<String, Value> = params
        .into_iter()
        .flatten()
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    reader.props(source.params, &fields, path);
    reader.unknown_keys(&fields, |key| source.params.iter().any(|prop| prop.name == key), path);
}
