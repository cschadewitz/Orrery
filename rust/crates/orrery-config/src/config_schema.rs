//! `OrreryConfigSchema` described as a flat list of fields, so `config.get` can hand the app
//! something to render a form from (#174).
//!
//! It is derived by walking the schema rather than written out by hand, for the obvious reason: a
//! hand-written copy is a second source of truth that goes stale the first time somebody adds a field to
//! the configuration and does not think of this file. The cost is that the walker has to be honest about
//! what it cannot describe: a node it does not recognise is reported with type `unknown`, not guessed at
//! and not dropped, because a form that silently omits a field is worse than one that shows a field it
//! can only edit as text (RULES.md rule 12).
//!
//! **Paths describe the schema, not a document.** An array's element type is written once as `hosts[]`
//! and the form repeats it per element; nothing here knows how many hosts a particular config has.
//!
//! **A union is flattened, and its discriminator becomes an enum.** `workspace` and `humanInput` are
//! discriminated unions, and what a form needs from one is "pick a provider, then fill in that
//! provider's fields". So every branch's fields are emitted at the same path, the literal
//! discriminators are merged into one `enum` of the values, and a field that is not in every branch is
//! `required: false`, because it genuinely is not required, for the branches that lack it.

use indexmap::IndexMap;
use orrery_js::json::{self, Value};
use orrery_model::ORRERY_CONFIG_SCHEMA;
use orrery_protocol::{ConfigFieldDescription, ConfigFieldType, ConfigSchemaDescription};
use orrery_schema::{Kind, Schema, Segment};

type Fields = IndexMap<String, ConfigFieldDescription>;

/// The whole config schema, flattened, in declaration order.
pub fn describe_config_schema() -> ConfigSchemaDescription {
    let mut fields = Fields::new();
    walk(&ORRERY_CONFIG_SCHEMA, "", &mut fields, &[]);
    fields.into_values().collect()
}

/// Merge a field into the accumulator. Two branches of a union describing the same path are folded
/// rather than duplicated: their enum values are unioned, and the field is required only if both
/// branches require it.
fn emit(fields: &mut Fields, field: ConfigFieldDescription) {
    let Some(existing) = fields.get_mut(&field.path) else {
        fields.insert(field.path.clone(), field);
        return;
    };
    existing.required &= field.required;
    if let Some(more) = field.r#enum {
        let values = existing.r#enum.get_or_insert_default();
        for value in more {
            if !values.contains(&value) {
                values.push(value);
            }
        }
    }
}

/// A node without the wrappers that say "this may be absent", and what they mean.
struct Unwrapped<'a> {
    schema: &'a Schema,
    required: bool,
    default: Option<&'a Value>,
}

/// Peel the wrappers that say "this may be absent" off a node, keeping what they mean.
///
/// `z.string().default("x")` is a default wrapping a string; for a form the string is the type and the
/// default is why it is not required. An optional and a nullable say the same thing without a value.
///
/// It does **not** peel a pipe, which is what `.transform()` produces, and that is a constraint on the
/// schema rather than a gap here: a transformed field describes as `unknown` with no fields under it,
/// and a form cannot draw what it cannot see. `agents[].permissions` was such a field until #140 moved
/// the default-rule injection out of the permission policy's schema and into evaluation.
fn unwrap(schema: &Schema) -> Unwrapped<'_> {
    let mut out = Unwrapped {
        schema,
        required: true,
        default: None,
    };
    loop {
        match &out.schema.node().kind {
            Kind::Default { of, value } => {
                out.default = Some(value);
                out.schema = of;
            }
            Kind::Optional(of) | Kind::Nullable(of) => out.schema = of,
            _ => return out,
        }
        out.required = false;
    }
}

/// `required` is always relative to the field's own parent - "if you are writing a host, you must give
/// it an id" - and never compounded with whether the parent itself is required. A form draws a field
/// inside a section it has already decided to show, so compounding would mark every field of an
/// optional section as optional and say nothing useful.
fn walk(schema: &Schema, path: &str, fields: &mut Fields, seen: &[&Schema]) {
    let peeled = unwrap(schema);
    let node = peeled.schema.node();
    let base = |kind: ConfigFieldType| ConfigFieldDescription {
        default: peeled.default.cloned(),
        help: help(schema, peeled.schema),
        ..ConfigFieldDescription::new(path.to_owned(), kind, peeled.required)
    };
    let choice = |values: &[Value]| ConfigFieldDescription {
        r#enum: Some(values.iter().map(text_of).collect()),
        ..base(ConfigFieldType::Enum)
    };
    // A schema that reaches itself would walk forever; the root has no path and is never a field of its
    // own.
    if seen.iter().any(|above| above.is(peeled.schema)) {
        return;
    }
    let nested = [seen, &[peeled.schema]].concat();

    match &node.kind {
        Kind::Object(object) => {
            if !path.is_empty() {
                emit(fields, base(ConfigFieldType::Object));
            }
            for (key, child) in &object.shape {
                walk(child, &child_path(path, key), fields, &nested);
            }
        }
        Kind::Array(item) => {
            emit(fields, base(ConfigFieldType::Array));
            walk(item, &format!("{path}[]"), fields, &nested);
        }
        // A record's keys are the document's, not the schema's, so there is no path to describe under
        // it: the form draws key/value pairs.
        Kind::Record { .. } => emit(fields, base(ConfigFieldType::Record)),
        Kind::Union(options) | Kind::Tagged { of: options, .. } => {
            // Each branch is walked on its own, then merged: a field only one branch has is not
            // required, because choosing the other branch is a legitimate way to leave it out.
            let branches: Vec<Fields> = options
                .iter()
                .map(|option| {
                    let mut own = Fields::new();
                    walk(option, path, &mut own, &nested);
                    own
                })
                .collect();
            for field in branches.iter().flat_map(IndexMap::values) {
                let in_every = branches.iter().all(|branch| branch.contains_key(&field.path));
                let mut field = field.clone();
                field.required &= in_every;
                emit(fields, field);
            }
            // Every branch of a discriminated union is an object, so the object entry is already
            // emitted above; a union of scalars falls through to `unknown` rather than guessing.
            if !fields.contains_key(path) && !path.is_empty() {
                emit(fields, base(ConfigFieldType::Unknown));
            }
        }
        Kind::Enum(values) => emit(fields, choice(values)),
        // A string literal is a one-value enum, which is exactly what a discriminator is; a numeric or
        // boolean one (`version: 1`) is better described by its type than by a dropdown holding one item.
        Kind::Literal(values) if values.iter().all(Value::is_string) => emit(fields, choice(values)),
        Kind::Literal(values) => emit(
            fields,
            base(match values.first() {
                Some(Value::String(_)) => ConfigFieldType::String,
                Some(Value::Number(_)) => ConfigFieldType::Number,
                Some(Value::Bool(_)) => ConfigFieldType::Boolean,
                _ => ConfigFieldType::Unknown,
            }),
        ),
        Kind::String => emit(fields, base(ConfigFieldType::String)),
        Kind::Number => emit(fields, base(ConfigFieldType::Number)),
        Kind::Boolean => emit(fields, base(ConfigFieldType::Boolean)),
        _ => emit(fields, base(ConfigFieldType::Unknown)),
    }
}

/// What the schema says about a field, on its wrapper or on what is in it.
pub(crate) fn help(schema: &Schema, inner: &Schema) -> Option<String> {
    let said = schema
        .node()
        .description
        .as_ref()
        .or(inner.node().description.as_ref())?;
    (!said.is_empty()).then(|| said.clone())
}

/// `String(value)`, for a value that a schema names.
pub(crate) fn text_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => json::stringify(other),
    }
}

pub(crate) fn child_path(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_owned()
    } else {
        format!("{path}.{key}")
    }
}

/// A zod issue path turned into the dotted form a form places an error at:
/// `["hosts", 1, "transport"]` becomes `hosts[1].transport`.
///
/// It is the same spelling the schema description uses, with the index filled in - which is
/// what lets #175 line an error up with the field it drew. `#174`'s done-when is this
/// function: "a `config.set` with an invalid host transport returns the error at
/// `hosts[1].transport`".
pub fn dotted_path(path: &[Segment]) -> String {
    let mut out = String::new();
    for segment in path {
        match segment {
            Segment::Key(key) if out.is_empty() => out.push_str(key),
            Segment::Key(key) => {
                out.push('.');
                out.push_str(key);
            }
            Segment::Index(index) => out.push_str(&format!("[{index}]")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use orrery_schema::path;

    #[test]
    fn a_path_is_written_as_the_form_writes_it() {
        assert_eq!(dotted_path(&path!["hosts", 1, "transport"]), "hosts[1].transport");
        assert_eq!(
            dotted_path(&path!["agents", 0, "permissions", "rules", 2, "decision"]),
            "agents[0].permissions.rules[2].decision"
        );
        assert_eq!(dotted_path(&[]), "");
        assert_eq!(dotted_path(&path![0, "a", 2, 3]), "[0].a[2][3]");
    }
}
