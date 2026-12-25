//! Typed workflow launch inputs (#330): the optional `inputSchema` a workflow declares beside its
//! informational `inputs` descriptions (packages/core/src/model/workflow-inputs.ts), and that schema
//! applied to the vars a run would start with (packages/core/src/workflow/inputs.ts). Pure: a run's
//! admission and a client's preflight run exactly this.
//!
//! A declaration says what a *launch var* must look like: its type, whether it is required, its default
//! and its constraints. These are the values a run starts with (`run.created`'s `vars`), not an agent
//! node's artifact `inputs` and not the answer to a human-input gate; those are validated where they are
//! produced.
//!
//! The declaration language is deliberately small and closed: a field the parser does not know is an
//! authoring error rather than a constraint silently ignored, so a typo in `requried` fails at load time
//! instead of admitting a run it was meant to refuse.
//!
//! Resolution is declaration defaults, then the workflow's `vars`, then the supplied launch vars, later
//! sources winning. Nothing is coerced: `"3"` is not a number, `"true"` is not a boolean. Messages say
//! what is wrong and never what the value was.
//!
//! Piece: CORE.

use indexmap::IndexMap;
use orrery_base::JsonObject;
use orrery_js::json::{self, Exotic, Value};
use orrery_js::regexp::RegExp;
use orrery_js::{number, regexp, string};
use orrery_schema::fields::read;
use orrery_schema::{RefineCtx, Segment, path};

pub use crate::model_workflow_inputs::{
    EnumValue, WorkflowInputDeclaration, WorkflowInputDeclarationType as WorkflowInputType,
};
use crate::workflow::{ValidationIssue, ValidationResult};
use crate::{WorkflowInputSchema, WorkflowInputUnknownPolicy};
use WorkflowInputType as InputType;

#[derive(Clone, Debug, PartialEq)]
pub struct WorkflowInputsResult {
    pub validation: ValidationResult,
    /// The resolved vars a run starts with. Empty when `validation.ok` is false: a caller must check
    /// `ok` and never admit a launch on these.
    pub vars: JsonObject,
}

fn is_undefined(value: &Value) -> bool {
    matches!(Exotic::of(value), Some(Exotic::Undefined))
}

/// Validate `supplied` against a definition's `inputSchema`, resolving defaults and the workflow's own
/// `vars` beneath them.
pub fn validate_workflow_inputs(
    workflow_vars: &IndexMap<String, Value>,
    schema: Option<&WorkflowInputSchema>,
    supplied: &JsonObject,
) -> WorkflowInputsResult {
    let mut vars = JsonObject::new();
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let sources = || workflow_vars.iter().chain(supplied);
    let Some(schema) = schema else {
        // No declaration: the legacy merge, exactly as runs have always started.
        for (name, value) in sources() {
            vars.insert(name.clone(), value.clone());
        }
        // Here `undefined` does override what lies beneath it, and is then no value itself.
        vars.retain(|_, value| !is_undefined(value));
        json::order_index_keys(&mut vars);
        return WorkflowInputsResult {
            validation: ValidationResult::new(errors, warnings),
            vars,
        };
    };

    let defaults = schema.fields.iter();
    let defaults = defaults.filter_map(|(name, declaration)| Some((name, declaration.default.as_ref()?)));
    // An explicit `undefined` is absence, not an override of a default.
    for (name, value) in defaults.chain(sources()).filter(|(_, value)| !is_undefined(value)) {
        vars.insert(name.clone(), value.clone());
    }
    for (name, declaration) in &schema.fields {
        let path = format!("vars.{name}");
        match vars.get(name) {
            Some(value) => {
                check_input_value(
                    declaration,
                    value,
                    &path,
                    &mut errors,
                    declaration.sensitive == Some(true),
                );
            }
            None if declaration.required == Some(true) => errors.push(ValidationIssue::new(path, "is required")),
            None => {}
        }
    }

    let policy = schema.unknown.unwrap_or(WorkflowInputUnknownPolicy::Allow);
    for (name, value) in supplied {
        if schema.fields.contains_key(name) || workflow_vars.contains_key(name) || is_undefined(value) {
            continue;
        }
        let path = format!("vars.{name}");
        match policy {
            WorkflowInputUnknownPolicy::Allow => {}
            WorkflowInputUnknownPolicy::Warn => warnings.push(ValidationIssue::new(
                path,
                "is not a declared input; it is passed through",
            )),
            WorkflowInputUnknownPolicy::Reject => errors.push(ValidationIssue::new(path, "is not a declared input")),
        }
    }

    let validation = ValidationResult::new(errors, warnings);
    if !validation.ok {
        vars.clear();
    }
    json::order_index_keys(&mut vars);
    WorkflowInputsResult { validation, vars }
}

/// Check one value against one declaration, appending an issue per failure to `errors`. `sensitive` is
/// inherited from an enclosing declaration and keeps the declared enum out of the message too, since for
/// a secret-bearing input the allowed values are themselves secret.
pub fn check_input_value(
    declaration: &WorkflowInputDeclaration,
    value: &Value,
    path: &str,
    errors: &mut Vec<ValidationIssue>,
    sensitive: bool,
) {
    let secret = sensitive || declaration.sensitive == Some(true);
    macro_rules! fail {
        ($($message:tt)+) => { errors.push(ValidationIssue::new(path, format!($($message)+))) };
    }
    if value.is_null() {
        if declaration.nullable != Some(true) {
            fail!("must not be null");
        }
        return;
    }
    let actual = kind_of(value);
    match declaration.r#type {
        InputType::String => {
            let Some(text) = value.as_str() else {
                return fail!("expected string, got {actual}");
            };
            let length = string::len(text) as i64;
            if let Some(min) = declaration.min_length.filter(|min| length < *min) {
                fail!("must be at least {min} characters");
            }
            if let Some(max) = declaration.max_length.filter(|max| length > *max) {
                fail!("must be at most {max} characters");
            }
            if let Some(pattern) = &declaration.pattern
                && !RegExp::new(pattern, "u").is_ok_and(|pattern| pattern.test(text))
            {
                if secret {
                    fail!("does not match the declared pattern");
                } else {
                    fail!("must match /{pattern}/");
                }
            }
        }
        InputType::Number | InputType::Integer => {
            let Some(found) = value.as_f64() else {
                return fail!("expected {}, got {actual}", declaration.r#type);
            };
            if declaration.r#type == InputType::Integer && !number::is_integer(found) {
                return fail!("expected integer, got a fraction");
            }
            if let Some(min) = declaration.minimum.filter(|min| found < *min) {
                fail!("must be at least {}", number::to_string(min));
            }
            if let Some(max) = declaration.maximum.filter(|max| found > *max) {
                fail!("must be at most {}", number::to_string(max));
            }
        }
        InputType::Boolean => {
            if !value.is_boolean() {
                return fail!("expected boolean, got {actual}");
            }
        }
        // The id of a configured secret (#363), never the credential itself.
        InputType::Secret => {
            let Some(id) = value.as_str() else {
                return fail!("expected the id of a configured secret, got {actual}");
            };
            if !regexp!(r"^[A-Za-z0-9][A-Za-z0-9._-]*$").test(id) {
                return fail!("is not a secret id (letters, digits, '.', '_' and '-')");
            }
        }
        InputType::Array => {
            let Some(items) = value.as_array() else {
                return fail!("expected array, got {actual}");
            };
            let length = items.len() as i64;
            if let Some(min) = declaration.min_items.filter(|min| length < *min) {
                fail!("must have at least {min} items");
            }
            if let Some(max) = declaration.max_items.filter(|max| length > *max) {
                fail!("must have at most {max} items");
            }
            if let Some(each) = &declaration.items {
                for (i, item) in items.iter().enumerate() {
                    check_input_value(each, item, &format!("{path}[{i}]"), errors, secret);
                }
            }
        }
        InputType::Object => {
            let Some(record) = value.as_object().filter(|_| actual == "object") else {
                return fail!("expected object, got {actual}");
            };
            for (key, property) in declaration.properties.iter().flatten() {
                let at = format!("{path}.{key}");
                match record.get(key).filter(|value| !is_undefined(value)) {
                    Some(value) => check_input_value(property, value, &at, errors, secret),
                    None if property.required == Some(true) => errors.push(ValidationIssue::new(at, "is required")),
                    None => {}
                }
            }
            if declaration.additional_properties == Some(false) {
                let declared = |key: &String| {
                    let properties = declaration.properties.as_ref();
                    properties.is_some_and(|properties| properties.contains_key(key))
                };
                for key in record.keys().filter(|key| !declared(key)) {
                    let at = if secret {
                        path.to_owned()
                    } else {
                        format!("{path}.{key}")
                    };
                    errors.push(ValidationIssue::new(at, "is not a declared property"));
                }
            }
        }
    }
    if let Some(allowed) = &declaration.r#enum
        && !allowed.iter().any(|allowed| same(allowed, value))
    {
        if secret {
            fail!("is not one of the declared values");
        } else {
            let allowed: Vec<String> = allowed.iter().map(enum_text).collect();
            fail!("must be one of: {}", allowed.join(", "));
        }
    }
}

/// `===`
fn same(allowed: &EnumValue, value: &Value) -> bool {
    match allowed {
        EnumValue::String(allowed) => value.as_str() == Some(allowed),
        EnumValue::Number(allowed) => value.as_f64() == Some(*allowed),
        EnumValue::Boolean(allowed) => value.as_bool() == Some(*allowed),
    }
}

fn enum_text(value: &EnumValue) -> String {
    match value {
        EnumValue::String(text) => text.clone(),
        EnumValue::Number(value) => number::to_string(*value),
        EnumValue::Boolean(value) => value.to_string(),
    }
}

/// The JSON kind of a value, for a message that names the type and never the value.
fn kind_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Array(_) => "array",
        Value::String(_) => "string",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::Object(_) => match Exotic::of(value) {
            None => "object",
            Some(Exotic::Undefined) => "undefined",
            Some(Exotic::NaN | Exotic::Infinity | Exotic::NegativeInfinity) => "non-finite number",
            Some(Exotic::Instance(_)) => "non-plain object",
        },
    }
}

/// The refinement of a declaration, wherever it is in a schema: constraints that cannot apply to the
/// declared type, or that contradict each other.
pub fn check_input_declaration(value: &Value, ctx: &mut RefineCtx) {
    let declaration: WorkflowInputDeclaration = match read(value) {
        Ok(declaration) => declaration,
        // Only a value that its schema accepted comes here.
        Err(error) => return ctx.add_message(error.to_string()),
    };
    let d = &declaration;
    let kind = d.r#type;
    let mut only = |keys: &[(&str, bool)], types: &[InputType]| {
        if types.contains(&kind) {
            return;
        }
        for (key, _) in keys.iter().filter(|(_, set)| *set) {
            ctx.add_issue([*key], format!("'{key}' does not apply to type '{kind}'"));
        }
    };
    only(
        &[
            ("minLength", d.min_length.is_some()),
            ("maxLength", d.max_length.is_some()),
            ("pattern", d.pattern.is_some()),
        ],
        &[InputType::String],
    );
    only(
        &[("minimum", d.minimum.is_some()), ("maximum", d.maximum.is_some())],
        &[InputType::Number, InputType::Integer],
    );
    only(
        &[
            ("items", d.items.is_some()),
            ("minItems", d.min_items.is_some()),
            ("maxItems", d.max_items.is_some()),
        ],
        &[InputType::Array],
    );
    only(
        &[
            ("properties", d.properties.is_some()),
            ("additionalProperties", d.additional_properties.is_some()),
        ],
        &[InputType::Object],
    );
    if let Some(allowed) = &d.r#enum {
        if matches!(kind, InputType::Object | InputType::Array) {
            ctx.add_issue(["enum"], format!("'enum' does not apply to type '{kind}'"));
        } else {
            for (i, value) in allowed.iter().enumerate() {
                let ok = match kind {
                    InputType::String | InputType::Secret => matches!(value, EnumValue::String(_)),
                    InputType::Boolean => matches!(value, EnumValue::Boolean(_)),
                    InputType::Integer => matches!(value, EnumValue::Number(value) if number::is_integer(*value)),
                    _ => matches!(value, EnumValue::Number(_)),
                };
                if !ok {
                    ctx.add_issue(path!["enum", i], format!("enum value is not of type '{kind}'"));
                }
            }
        }
    }
    let mut order = |low: &str, high: &str, wrong: bool| {
        if wrong {
            ctx.add_issue([low], format!("'{low}' is greater than '{high}'"));
        }
    };
    let above = |low: Option<i64>, high: Option<i64>| low.zip(high).is_some_and(|(low, high)| low > high);
    order("minLength", "maxLength", above(d.min_length, d.max_length));
    let bounds = d.minimum.zip(d.maximum);
    order("minimum", "maximum", bounds.is_some_and(|(low, high)| low > high));
    order("minItems", "maxItems", above(d.min_items, d.max_items));
    if let Some(pattern) = &d.pattern
        && RegExp::new(pattern, "u").is_err()
    {
        ctx.add_issue(["pattern"], "'pattern' is not a valid regular expression");
    }
}

/// The refinement of a whole `inputSchema`.
pub fn check_input_schema(value: &Value, ctx: &mut RefineCtx) {
    let schema: WorkflowInputSchema = match read(value) {
        Ok(schema) => schema,
        Err(error) => return ctx.add_message(error.to_string()),
    };
    for (name, declaration) in &schema.fields {
        let mut nested = Vec::new();
        below(declaration, &mut path!["fields", name].to_vec(), &mut nested);
        for (at, declaration) in &nested {
            if declaration.r#type == InputType::Secret {
                ctx.add_issue(
                    at.iter().chain(&path!["type"]),
                    "a 'secret' input is only supported at the top level",
                );
            }
        }
        for (at, declaration) in &nested {
            if declaration.default.is_some() {
                ctx.add_issue(
                    at.iter().chain(&path!["default"]),
                    "defaults are only supported on top-level inputs",
                );
            }
        }
        let Some(default) = &declaration.default else {
            continue;
        };
        // A default that its own declaration would refuse makes every launch that relies on it fail.
        let mut errors = Vec::new();
        check_input_value(
            declaration,
            default,
            "default",
            &mut errors,
            declaration.sensitive == Some(true),
        );
        for error in errors {
            ctx.add_issue(
                path!["fields", name, "default"],
                format!("{}: {}", error.path, error.message),
            );
        }
    }
}

/// Every declaration below `declaration`, with its path: items first, each before what is below it.
fn below<'a>(
    declaration: &'a WorkflowInputDeclaration,
    at: &mut Vec<Segment>,
    found: &mut Vec<(Vec<Segment>, &'a WorkflowInputDeclaration)>,
) {
    let items = declaration
        .items
        .iter()
        .map(|items| (path!["items"].to_vec(), &**items));
    let properties = declaration.properties.iter().flatten();
    let properties = properties.map(|(key, property)| (path!["properties", key].to_vec(), property));
    for (step, inner) in items.chain(properties) {
        let depth = at.len();
        at.extend(step);
        found.push((at.clone(), inner));
        below(inner, at, found);
        at.truncate(depth);
    }
}

/// The declaration as discovery may show it: a sensitive input keeps its type, description and
/// constraints but loses its `default` and `enum`, which are values, at every depth.
pub fn redact_workflow_input_schema(schema: &WorkflowInputSchema) -> WorkflowInputSchema {
    let redacted = |(name, declaration): (&String, _)| (name.clone(), redact_declaration(declaration, false));
    WorkflowInputSchema {
        fields: schema.fields.iter().map(redacted).collect(),
        unknown: schema.unknown,
    }
}

fn redact_declaration(declaration: &WorkflowInputDeclaration, inherited: bool) -> WorkflowInputDeclaration {
    let sensitive = inherited || declaration.sensitive == Some(true);
    let mut out = declaration.clone();
    if sensitive || contains_sensitive_input(declaration) {
        out.default = None;
    }
    if sensitive {
        out.r#enum = None;
    }
    if let Some(items) = &mut out.items {
        **items = redact_declaration(items, sensitive);
    }
    for property in out.properties.iter_mut().flat_map(IndexMap::values_mut) {
        *property = redact_declaration(property, sensitive);
    }
    out
}

/// Whether a value contains any sensitive declaration, including object properties and array items.
fn contains_sensitive_input(declaration: &WorkflowInputDeclaration) -> bool {
    declaration.sensitive == Some(true)
        || declaration.items.as_deref().is_some_and(contains_sensitive_input)
        || declaration
            .properties
            .iter()
            .flat_map(IndexMap::values)
            .any(contains_sensitive_input)
}

/// Top-level vars containing sensitive declarations; omit the whole value from discovery.
pub fn sensitive_input_names(schema: Option<&WorkflowInputSchema>) -> Vec<&str> {
    schema
        .into_iter()
        .flat_map(|schema| &schema.fields)
        .filter(|(_, declaration)| contains_sensitive_input(declaration))
        .map(|(name, _)| name.as_str())
        .collect()
}
