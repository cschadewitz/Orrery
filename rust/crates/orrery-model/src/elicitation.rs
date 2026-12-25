//! Agent questions (#1133, #1169): an ACP `elicitation/create` form, as Orrery shows it to a person
//! and as it checks the answer. From packages/core/src/model/elicitation.ts.
//!
//! An agent asks a question with a JSON Schema form. Orrery keeps a closed subset of that schema:
//! single choice, multiple choice, text, number and yes/no fields. A form outside the subset is
//! declined rather than shown in part, and so is a form that asks for a secret or has no fields at
//! all: a form without fields is a confirmation, the shape an approval takes, and an agent question
//! is never permission authority.
//!
//! The answer to such a question is one string, like every human input's: the JSON of an
//! [`ElicitationAnswer`]. [`parse_elicitation_answer`] is the one check of it, used where the answer
//! is accepted and again before it is handed to the agent.

use std::collections::HashSet;

use indexmap::IndexMap;
use orrery_base::{ErrorCode, OrreryError, Result, json as json_value};
use orrery_js::{date, json, number, regexp, string};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use url::Url;

use crate::generated::model_elicitation::{
    ELICITATION_LIMITS, ElicitationField, ElicitationFieldBoolean, ElicitationFieldChoice, ElicitationFieldMulti,
    ElicitationFieldNumber, ElicitationFieldText, ElicitationFieldTextFormat, ElicitationForm, ElicitationLimits,
    ElicitationOption,
};

const LIMITS: ElicitationLimits = ELICITATION_LIMITS;
/// Characters in a field's name.
const KEY_MAX: i64 = 200;
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub enum ElicitationAnswer {
    /// Each value is a string, a number, a boolean or a list of strings.
    Accept {
        content: IndexMap<String, Value>,
    },
    Decline,
}

/// The one string an [`ElicitationAnswer`] is recorded and delivered as.
pub fn encode_elicitation_answer(answer: &ElicitationAnswer) -> String {
    json::stringify(&json::to_value(answer))
}

/// Keywords of the form itself Orrery reads or checks.
const FORM_KEYS: &[&str] = &[
    "type",
    "properties",
    "required",
    "additionalProperties",
    "$schema",
    "title",
    "description",
];
/// Annotations every field may carry; Orrery shows them or reads them for secrets.
const FIELD_KEYS: &[&str] = &["type", "title", "description", "default", "_meta", "writeOnly"];
const ITEM_KEYS: &[&str] = &["type", "oneOf", "anyOf", "enum", "enumNames"];
const OPTION_KEYS: &[&str] = &["const", "title", "description", "_meta"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Choice,
    Text,
    Number,
    Boolean,
    Multi,
}

impl Kind {
    /// The constraints Orrery enforces, by field kind.
    fn keys(self) -> &'static [&'static str] {
        match self {
            Kind::Choice => &["oneOf", "anyOf", "enum", "enumNames"],
            Kind::Text => &["minLength", "maxLength", "format"],
            Kind::Number => &["minimum", "maximum"],
            Kind::Boolean => &[],
            Kind::Multi => &["items", "minItems", "maxItems", "uniqueItems"],
        }
    }
}

/// `key in Object.prototype`: a field name is data, never object bookkeeping.
pub(crate) fn is_reserved(key: &str) -> bool {
    matches!(
        key,
        "__defineGetter__"
            | "__defineSetter__"
            | "__lookupGetter__"
            | "__lookupSetter__"
            | "__proto__"
            | "constructor"
            | "hasOwnProperty"
            | "isPrototypeOf"
            | "propertyIsEnumerable"
            | "toLocaleString"
            | "toString"
            | "valueOf"
    )
}

fn text(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_owned)
}

fn finite(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64)
}

/// A whole number of 0 or more. One past the safe integers is kept as it is, for the check of the
/// whole form to refuse.
fn count(value: Option<&Value>) -> Option<f64> {
    finite(value).filter(|n| number::is_integer(*n) && *n >= 0.0)
}

/// The first keyword of `raw` outside `allowed`, if any.
fn unenforced<'a>(raw: &'a Map<String, Value>, allowed: &[&str], also: &[&str]) -> Option<&'a str> {
    raw.keys()
        .map(String::as_str)
        .find(|key| !allowed.contains(key) && !also.contains(key))
}

/// The form Orrery shows for an agent's `requestedSchema`, or why it declines it. Fields keep the
/// schema's property order. Nothing outside the subset is dropped silently: an unknown field type
/// refuses the whole form, because a form answered without one of its fields is not the answer the
/// agent asked for.
pub fn elicitation_form(
    message: &str,
    requested_schema: Option<&Value>,
) -> std::result::Result<ElicitationForm, String> {
    let Some(schema) = requested_schema.and_then(Value::as_object) else {
        return Err("the form has no schema".into());
    };
    if schema.get("type").is_some_and(|r#type| r#type != "object") {
        return Err("the form is not an object schema".into());
    }
    if let Some(top) = unenforced(schema, FORM_KEYS, &[]) {
        return Err(format!("the form sets '{top}', which Orrery does not enforce"));
    }
    if schema
        .get("additionalProperties")
        .is_some_and(|value| *value != Value::Bool(false))
    {
        return Err("the form allows fields it does not name".into());
    }
    let properties = schema.get("properties").and_then(Value::as_object);
    let Some(properties) = properties.filter(|properties| !properties.is_empty()) else {
        return Err("the form has no fields: a confirmation is not a question Orrery answers".into());
    };
    // `required` is validated, not filtered: a name Orrery dropped would be a field it let go
    // empty. Absent is "none required"; anything else, null included, must be the list itself.
    let Some(required) = required_names(schema.get("required"), properties) else {
        return Err("the form's required list names fields it does not have".into());
    };
    let mut fields = Vec::with_capacity(properties.len());
    for (key, raw) in properties {
        fields.push(elicitation_field(key, raw, required.contains(key.as_str()))?);
    }
    let form = ElicitationForm {
        message: message.to_owned(),
        fields,
    };
    match form_issue(&form) {
        Some(issue) => Err(format!("the form is beyond what Orrery shows ({issue})")),
        None => Ok(form),
    }
}

fn required_names<'a>(listed: Option<&'a Value>, properties: &Map<String, Value>) -> Option<HashSet<&'a str>> {
    let Some(listed) = listed else {
        return Some(HashSet::new());
    };
    let mut names = HashSet::new();
    for name in listed.as_array()? {
        let name = name.as_str().filter(|name| properties.contains_key(*name))?;
        if !names.insert(name) {
            return None;
        }
    }
    Some(names)
}

fn elicitation_field(key: &str, raw: &Value, required: bool) -> std::result::Result<ElicitationField, String> {
    let name = key;
    let refuse = |why: &str| Err(format!("field '{name}' {why}"));
    let Some(raw) = raw.as_object() else {
        return refuse("has no schema");
    };
    if is_reserved(key) {
        return refuse("has a name Orrery reserves");
    }
    // A secret is never collected through a question: the answer is recorded in the run's log.
    let codex = raw.get("_meta").and_then(|meta| meta.get("codex"));
    let is_true = |value: Option<&Value>| value == Some(&Value::Bool(true));
    if is_true(raw.get("writeOnly"))
        || is_true(codex.and_then(|codex| codex.get("isSecret")))
        || raw.get("format").is_some_and(|format| format == "password")
    {
        return refuse("asks for a secret, which Orrery does not collect through a question");
    }
    // Every keyword left is one Orrery enforces or only shows. A constraint it would not check is
    // refused rather than dropped: both checks of the answer read this form, not the agent's.
    let r#type = raw.get("type").and_then(Value::as_str);
    let kind = match r#type {
        Some("string") if has_choices(raw) => Kind::Choice,
        Some("string") => Kind::Text,
        Some("number" | "integer") => Kind::Number,
        Some("boolean") => Kind::Boolean,
        Some("array") => Kind::Multi,
        _ => return refuse("has a type Orrery cannot show"),
    };
    if let Some(extra) = unenforced(raw, FIELD_KEYS, kind.keys()) {
        return refuse(&format!("sets '{extra}', which Orrery does not enforce"));
    }
    let format = raw.get("format").and_then(Value::as_str);
    let format = format.and_then(ElicitationFieldTextFormat::parse);
    if kind == Kind::Text && raw.contains_key("format") && format.is_none() {
        return refuse("has a format Orrery does not check");
    }
    // A bound Orrery cannot read is a bound it would not enforce.
    for bound in ["minLength", "maxLength", "minItems", "maxItems"] {
        if raw.contains_key(bound) && count(raw.get(bound)).is_none() {
            return refuse(&format!("has a '{bound}' Orrery cannot read"));
        }
    }
    for bound in ["minimum", "maximum"] {
        if raw.contains_key(bound) && finite(raw.get(bound)).is_none() {
            return refuse(&format!("has a '{bound}' Orrery cannot read"));
        }
    }
    let whole = |name: &str| count(raw.get(name)).map(|n| n as i64);
    const WITHOUT_OPTIONS: &str = "is a list without options, which Orrery cannot show";
    let default = raw.get("default");
    let (key, title, description) = (key.to_owned(), text(raw.get("title")), text(raw.get("description")));
    Ok(match kind {
        Kind::Choice => match choices(raw) {
            Some(options) => ElicitationField::Choice(ElicitationFieldChoice {
                key,
                title,
                description,
                required,
                options,
                default: text(default),
            }),
            None => return refuse("has options Orrery cannot read"),
        },
        Kind::Text => ElicitationField::Text(ElicitationFieldText {
            key,
            title,
            description,
            required,
            min_length: whole("minLength"),
            max_length: whole("maxLength"),
            format,
            default: text(default),
        }),
        Kind::Number => ElicitationField::Number(ElicitationFieldNumber {
            key,
            title,
            description,
            required,
            integer: r#type == Some("integer"),
            minimum: finite(raw.get("minimum")),
            maximum: finite(raw.get("maximum")),
            default: finite(default),
        }),
        Kind::Boolean => ElicitationField::Boolean(ElicitationFieldBoolean {
            key,
            title,
            description,
            required,
            default: default.and_then(Value::as_bool),
        }),
        Kind::Multi => {
            let Some(items) = raw.get("items").and_then(Value::as_object) else {
                return refuse(WITHOUT_OPTIONS);
            };
            if let Some(item) = unenforced(items, ITEM_KEYS, &[]) {
                return refuse(&format!("sets '{item}' on its items, which Orrery does not enforce"));
            }
            if items.get("type").is_some_and(|r#type| r#type != "string") {
                return refuse("lists values that are not text");
            }
            let Some(options) = has_choices(items).then(|| choices(items)).flatten() else {
                return refuse(WITHOUT_OPTIONS);
            };
            let defaults = default.and_then(Value::as_array);
            ElicitationField::Multi(ElicitationFieldMulti {
                key,
                title,
                description,
                required,
                options,
                min_items: whole("minItems"),
                max_items: whole("maxItems"),
                default: defaults.map(|list| list.iter().filter_map(|value| text(Some(value))).collect()),
            })
        }
    })
}

fn has_choices(raw: &Map<String, Value>) -> bool {
    ["oneOf", "anyOf", "enum"]
        .iter()
        .any(|key| raw.get(*key).is_some_and(Value::is_array))
}

/// The options of a choice schema that has some: titled `oneOf`/`anyOf` consts, or `enum` with
/// optional `enumNames`. `None` when Orrery cannot read them.
fn choices(raw: &Map<String, Value>) -> Option<Vec<ElicitationOption>> {
    // Each of these constrains the value on its own; with two, Orrery would show one and check one.
    let list = |key: &str| match raw.get(key) {
        None => Some(None),
        Some(value) => value.as_array().map(Some),
    };
    let (one_of, any_of, r#enum, names) = (list("oneOf")?, list("anyOf")?, list("enum")?, list("enumNames")?);
    let encodings = [one_of, any_of, r#enum].iter().flatten().count();
    if encodings > 1 || (names.is_some() && r#enum.is_none()) {
        return None;
    }
    let options: Vec<ElicitationOption> = if let Some(titled) = one_of.or(any_of) {
        titled.iter().map(titled_option).collect::<Option<_>>()?
    } else {
        let label = |at: usize| text(names.and_then(|names| names.get(at)));
        let option = |(at, value): (usize, &Value)| {
            let value = text(Some(value))?;
            Some(ElicitationOption {
                label: label(at).unwrap_or_else(|| value.clone()),
                value,
                description: None,
            })
        };
        r#enum?.iter().enumerate().map(option).collect::<Option<_>>()?
    };
    // A value offered twice matches two branches of a `oneOf`, which no answer then satisfies.
    let distinct: HashSet<_> = options.iter().map(|option| &option.value).collect();
    (distinct.len() == options.len()).then_some(options)
}

fn titled_option(option: &Value) -> Option<ElicitationOption> {
    let option = option.as_object()?;
    let value = text(option.get("const"))?;
    if unenforced(option, OPTION_KEYS, &[]).is_some() {
        return None;
    }
    Some(ElicitationOption {
        label: text(option.get("title")).unwrap_or_else(|| value.clone()),
        value,
        description: text(option.get("description")),
    })
}

/// The first issue `ElicitationFormSchema` has with a form that has the right shape, in its words.
fn form_issue(form: &ElicitationForm) -> Option<String> {
    let too_long = |text: &str, max: i64| {
        let length = string::code_point_len(text) as i64;
        (length > max).then(|| format!("Too big: expected string to have <={max} characters"))
    };
    let label = |text: Option<&str>| text.and_then(|text| too_long(text, LIMITS.label));
    let bound = |bound: Option<i64>| match bound? {
        n if n > MAX_SAFE_INTEGER => Some(format!("Too big: expected int to be <={MAX_SAFE_INTEGER}")),
        n if n < 0 => Some("Too small: expected number to be >=0".to_owned()),
        _ => None,
    };
    // Zod reads no item of a list that is over its cap, and says that one is empty after its items.
    let too_many = |length: usize, max: i64| {
        (length as i64 > max).then(|| format!("Too big: expected array to have <={max} items"))
    };
    let none = |length: usize| (length == 0).then(|| "Too small: expected array to have >=1 items".to_owned());
    let options = |options: &[ElicitationOption]| {
        let option = |option: &ElicitationOption| {
            label(Some(&option.value))
                .or_else(|| label(Some(&option.label)))
                .or_else(|| label(option.description.as_deref()))
        };
        too_many(options.len(), LIMITS.options)
            .or_else(|| options.iter().find_map(option))
            .or_else(|| none(options.len()))
    };
    let field = |field: &ElicitationField| {
        let empty = field.key().is_empty();
        empty
            .then(|| "Too small: expected string to have >=1 characters".to_owned())
            .or_else(|| too_long(field.key(), KEY_MAX))
            .or_else(|| label(field.title()))
            .or_else(|| label(field.description()))
            .or_else(|| match field {
                ElicitationField::Choice(field) => options(&field.options),
                ElicitationField::Multi(field) => options(&field.options)
                    .or_else(|| bound(field.min_items))
                    .or_else(|| bound(field.max_items)),
                ElicitationField::Text(field) => bound(field.min_length).or_else(|| bound(field.max_length)),
                ElicitationField::Number(_) | ElicitationField::Boolean(_) => None,
            })
    };
    let keys: HashSet<_> = form.fields.iter().map(ElicitationField::key).collect();
    too_long(&form.message, LIMITS.message)
        .or_else(|| too_many(form.fields.len(), LIMITS.fields))
        .or_else(|| form.fields.iter().find_map(field))
        .or_else(|| none(form.fields.len()))
        .or_else(|| (keys.len() != form.fields.len()).then(|| "field keys must be unique".to_owned()))
        .or_else(|| {
            let reserved = keys.iter().any(|key| is_reserved(key));
            reserved.then(|| "a field key is a name Orrery reserves".to_owned())
        })
}

fn refuse(reason: impl Into<String>) -> OrreryError {
    let reason = reason.into();
    OrreryError::new(
        ErrorCode::RunState,
        format!("the answer does not fit the question: {reason}"),
    )
    .with_details(json_value!({ "reason": reason }))
}

/// Read an answer to `form`, refusing anything the form did not ask for: an unknown field, a value
/// outside a field's options or bounds, a missing required field. Text is kept exactly as typed; an
/// empty text field is left out.
pub fn parse_elicitation_answer(form: &ElicitationForm, answer: &str) -> Result<ElicitationAnswer> {
    if string::len(answer) as i64 > LIMITS.answer {
        return Err(refuse("it is too long"));
    }
    let raw = json::parse(answer).ok();
    let Some(raw) = raw.as_ref().and_then(Value::as_object) else {
        return Err(refuse("it is not a form answer"));
    };
    let action = raw.get("action").and_then(Value::as_str);
    if action == Some("decline") {
        if raw.len() != 1 {
            return Err(refuse("a decline carries nothing else"));
        }
        return Ok(ElicitationAnswer::Decline);
    }
    if action != Some("accept") {
        return Err(refuse("its action is neither accept nor decline"));
    }
    if raw.keys().any(|key| key != "action" && key != "content") {
        return Err(refuse("it carries more than its content"));
    }
    let none = Map::new();
    let content = match raw.get("content") {
        None | Some(Value::Null) => &none,
        Some(Value::Object(content)) => content,
        Some(_) => return Err(refuse("its content is not a set of fields")),
    };
    let unknown = content
        .keys()
        .find(|key| !form.fields.iter().any(|field| field.key() == *key));
    if let Some(key) = unknown {
        return Err(refuse(format!("the form has no field '{key}'")));
    }
    let mut out = IndexMap::new();
    for field in &form.fields {
        let is_text = matches!(field, ElicitationField::Text(_));
        match content.get(field.key()).filter(|value| !(is_text && **value == "")) {
            Some(value) => {
                field_value(field, value).map_err(|reason| refuse(format!("'{}' {reason}", field.key())))?;
                out.insert(field.key().to_owned(), value.clone());
            }
            None if field.required() => return Err(refuse(format!("'{}' is required", field.key()))),
            None => {}
        }
    }
    Ok(ElicitationAnswer::Accept { content: out })
}

fn field_value(field: &ElicitationField, value: &Value) -> std::result::Result<(), String> {
    let refuse = |why: &str| Err(why.to_owned());
    match field {
        ElicitationField::Choice(field) => {
            if !field.options.iter().any(|option| *value == option.value.as_str()) {
                return refuse("is not one of its options");
            }
        }
        ElicitationField::Multi(field) => {
            let picks = value.as_array().map(|list| list.iter().map(Value::as_str));
            let Some(picks) = picks.and_then(Iterator::collect::<Option<Vec<_>>>) else {
                return refuse("is not a list of options");
            };
            if picks.iter().collect::<HashSet<_>>().len() != picks.len() {
                return refuse("repeats an option");
            }
            if !picks
                .iter()
                .all(|pick| field.options.iter().any(|option| option.value == *pick))
            {
                return refuse("has a value that is not an option");
            }
            let count = picks.len() as i64;
            if let Some(min) = field.min_items.filter(|min| count < *min) {
                return Err(format!("needs {min} or more"));
            }
            if let Some(max) = field.max_items.filter(|max| count > *max) {
                return Err(format!("takes {max} at most"));
            }
            if field.required && picks.is_empty() {
                return refuse("is required");
            }
        }
        ElicitationField::Text(field) => {
            let Some(text) = value.as_str() else {
                return refuse("is not text");
            };
            let length = string::len(text) as i64;
            if length > LIMITS.text {
                return refuse("is too long");
            }
            if let Some(max) = field.max_length.filter(|max| length > *max) {
                return Err(format!("is longer than {max}"));
            }
            if let Some(min) = field.min_length.filter(|min| length < *min) {
                return Err(format!("is shorter than {min}"));
            }
            if let Some(format) = field.format.filter(|format| !fits_format(*format, text)) {
                return Err(format!("is not a valid {}", format.as_str()));
            }
        }
        ElicitationField::Number(field) => {
            let Some(n) = value.as_f64() else {
                return refuse("is not a number");
            };
            if field.integer && !number::is_integer(n) {
                return refuse("is not a whole number");
            }
            if let Some(min) = field.minimum.filter(|min| n < *min) {
                return Err(format!("is below {}", number::to_string(min)));
            }
            if let Some(max) = field.maximum.filter(|max| n > *max) {
                return Err(format!("is above {}", number::to_string(max)));
            }
        }
        ElicitationField::Boolean(_) => {
            if !value.is_boolean() {
                return refuse("is not yes or no");
            }
        }
    }
    Ok(())
}

/// The form an agent question carries in its `human.requested` context, when it is one.
pub fn elicitation_of(context: Option<&Map<String, Value>>) -> Option<ElicitationForm> {
    let raw = json::to_value(context?.get("elicitation")?);
    let form: ElicitationForm = json::from_value(raw.clone()).ok()?;
    // The schema's objects are strict and optional never means null: whatever was read back
    // differs from what was there if a key was unknown or null.
    (json::to_value(&form) == raw && form_issue(&form).is_none()).then_some(form)
}

/// The text formats Orrery offers, checked as their JSON Schema names say.
fn fits_format(format: ElicitationFieldTextFormat, text: &str) -> bool {
    match format {
        ElicitationFieldTextFormat::Email => regexp!(r"^[^\s@]+@[^\s@]+$").test(text),
        ElicitationFieldTextFormat::Uri => {
            regexp!(r"^[A-Za-z][A-Za-z0-9+.-]*:\S*$").test(text) && Url::parse(text).is_ok()
        }
        ElicitationFieldTextFormat::Date => {
            // `Date.UTC` reads a year below 100 as one of the 20th century, which never matches.
            regexp!(r"^\d{4}-\d{2}-\d{2}$").test(text)
                && !text.starts_with("00")
                && date::parse(text).is_some_and(|at| date::to_iso_string(at).starts_with(text))
        }
        ElicitationFieldTextFormat::DateTime => {
            regexp!(r"^\d{4}-\d{2}-\d{2}[Tt]\d{2}:\d{2}:\d{2}(\.\d+)?([Zz]|[+-]\d{2}:\d{2})$").test(text)
                && date::parse(text).is_some()
                && fits_format(ElicitationFieldTextFormat::Date, &text[..10])
        }
    }
}
