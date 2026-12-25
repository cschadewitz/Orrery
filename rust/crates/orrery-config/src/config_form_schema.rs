//! Authoritative rich form metadata; no renderer schema copy and no plugin execution.

use orrery_js::json::Value;
use orrery_model::{ENV_VALUE_SCHEMA, ORRERY_CONFIG_SCHEMA};
use orrery_protocol::config_presentation::with_config_presentation;
use orrery_protocol::{
    ConfigFieldDescription, ConfigFieldShape, ConfigFieldShapeArray, ConfigFieldShapeObject, ConfigFieldShapeRecord,
    ConfigFieldShapeRecordValueKind, ConfigFieldShapeScalar, ConfigFieldShapeScalarAcceptsAbsent,
    ConfigFieldShapeScalarAcceptsNull, ConfigFieldShapeScalarDefault, ConfigFieldShapeScalarDefaultAvailable,
    ConfigFieldShapeScalarDefaultMetadataUnavailable, ConfigFieldShapeScalarDefaultNone,
    ConfigFieldShapeScalarDefaultWithheld, ConfigFieldShapeScalarVisibility as Visibility, ConfigFieldShapeUnion,
    ConfigFieldShapeUnsupported, ConfigFieldShapeUnsupportedReason, ConfigFieldType, ConfigFormSchema,
};
use orrery_schema::{Check, Kind, Rule, Schema};

use crate::config_form_defaults::audited_config_default;
use crate::config_form_visibility::config_field_visibility;
use crate::config_schema::{child_path, help, text_of};

/// Only audited core schemas enter this walker; callbacks and plugins are not discovered.
pub fn describe_config_form_schema() -> ConfigFormSchema {
    // Each key's label, tier, group and help ride on the schema (#1367), so no client keeps a table.
    ConfigFormSchema {
        root: with_config_presentation(describe_form_node(&ORRERY_CONFIG_SCHEMA, "")),
    }
}

/// One schema's shape, for a schema the caller trusts.
pub fn describe_form_node(schema: &Schema, path: &str) -> ConfigFieldShape {
    walk(schema, path, &[])
}

/// What a schema makes of a value that is not there, or is null. `None` when it cannot be told.
type Accepts = Option<bool>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Nothing {
    Absent,
    Null,
}

fn acceptance(schema: &Schema, value: Nothing, seen: &[&Schema]) -> Accepts {
    if seen.iter().any(|above| above.is(schema)) {
        return None;
    }
    let seen = [seen, &[schema]].concat();
    match &schema.node().kind {
        Kind::Optional(_) | Kind::Default { .. } if value == Nothing::Absent => Some(true),
        Kind::Nullable(_) if value == Nothing::Null => Some(true),
        Kind::Optional(of) | Kind::Nullable(of) | Kind::Default { of, .. } => acceptance(of, value, &seen),
        Kind::Union(options) | Kind::OneOf(options) | Kind::Tagged { of: options, .. } => {
            let values: Vec<Accepts> = options.iter().map(|option| acceptance(option, value, &seen)).collect();
            if values.contains(&Some(true)) {
                Some(true)
            } else if values.contains(&None) {
                None
            } else {
                Some(false)
            }
        }
        Kind::Null => Some(value == Nothing::Null),
        Kind::Undefined => Some(value == Nothing::Absent),
        Kind::Literal(values) => Some(value == Nothing::Null && values.contains(&Value::Null)),
        Kind::Object(_)
        | Kind::Array(_)
        | Kind::Record { .. }
        | Kind::String
        | Kind::Number
        | Kind::Boolean
        | Kind::Enum(_)
        | Kind::Never => Some(false),
        Kind::Unknown
        | Kind::Custom
        | Kind::Both(..)
        | Kind::Tuple { .. }
        | Kind::Pipe(..)
        | Kind::Transform(_)
        | Kind::Lazy(_)
        | Kind::NonOptional(_) => None,
    }
}

/// Named key rules a client validates with its own fixed code (#335). A client is never sent a pattern
/// to evaluate: a daemon-supplied expression has no bound on its evaluation time.
const KEY_FORMATS: &[(&str, &str)] = &[("^[A-Za-z0-9][A-Za-z0-9._-]*$", "catalog-id")];

/// The named rule that a record's string keys follow, if they have one; an error when the checks are
/// anything else.
fn key_format(checks: &[Check]) -> Result<Option<&'static str>, ()> {
    let rule = match checks {
        [] => return Ok(None),
        [check] => &check.rule,
        _ => return Err(()),
    };
    let Rule::Pattern { format, regexp } = rule else {
        return Err(());
    };
    if format != "regex" || !regexp.flags().is_empty() {
        return Err(());
    }
    let source = regexp.source();
    let named = KEY_FORMATS.iter().find(|(pattern, _)| *pattern == source);
    named.map(|(_, name)| Some(*name)).ok_or(())
}

/// What every shape says of its field.
struct Metadata {
    absent: Accepts,
    null: Accepts,
    visibility: Visibility,
    default: ConfigFieldShapeScalarDefault,
}

impl Metadata {
    fn absent(&self) -> ConfigFieldShapeScalarAcceptsAbsent {
        match self.absent {
            Some(accepts) => ConfigFieldShapeScalarAcceptsAbsent::Boolean(accepts),
            None => ConfigFieldShapeScalarAcceptsAbsent::MetadataUnavailable,
        }
    }

    fn null(&self) -> ConfigFieldShapeScalarAcceptsNull {
        match self.null {
            Some(accepts) => ConfigFieldShapeScalarAcceptsNull::Boolean(accepts),
            None => ConfigFieldShapeScalarAcceptsNull::MetadataUnavailable,
        }
    }

    fn unsupported(self, kind: &Kind) -> ConfigFieldShape {
        let default = match kind {
            Kind::Pipe(..) | Kind::Custom => ConfigFieldShapeScalarDefaultMetadataUnavailable {}.into(),
            _ => self.default,
        };
        ConfigFieldShape::Unsupported(ConfigFieldShapeUnsupported::new(
            ConfigFieldShapeScalarAcceptsAbsent::MetadataUnavailable,
            ConfigFieldShapeScalarAcceptsNull::MetadataUnavailable,
            Visibility::MetadataUnavailable,
            default,
            ConfigFieldShapeUnsupportedReason::Opaque,
        ))
    }
}

/// A schema without its wrappers, and the default that the outermost of them gives.
///
/// A schema's default is never shown: a factory's would have to run, and a literal one looks the same.
/// A non-secret field's literal comes from the audited table (#1363); every other default stays
/// withheld. Presence remains distinct from no default.
fn unwrap<'a>(source: &'a Schema, path: &str) -> (&'a Schema, ConfigFieldShapeScalarDefault) {
    let mut schema = source;
    let mut default = ConfigFieldShapeScalarDefault::from(ConfigFieldShapeScalarDefaultNone {});
    loop {
        schema = match &schema.node().kind {
            Kind::Default { of, .. } => {
                if matches!(default, ConfigFieldShapeScalarDefault::None(_)) {
                    let shown = config_field_visibility(path) == Visibility::NonSecret;
                    default = match audited_config_default(path).filter(|_| shown) {
                        Some(value) => ConfigFieldShapeScalarDefaultAvailable { value }.into(),
                        None => ConfigFieldShapeScalarDefaultWithheld {}.into(),
                    };
                }
                of
            }
            Kind::Optional(of) | Kind::Nullable(of) => of,
            _ => return (schema, default),
        };
    }
}

fn walk(source: &Schema, path: &str, seen: &[&Schema]) -> ConfigFieldShape {
    let (schema, default) = unwrap(source, path);
    let kind = &schema.node().kind;
    let meta = Metadata {
        absent: acceptance(source, Nothing::Absent, &[]),
        null: acceptance(source, Nothing::Null, &[]),
        visibility: config_field_visibility(path),
        default,
    };
    if seen.iter().any(|above| above.is(schema)) {
        return meta.unsupported(kind);
    }
    let nested = [seen, &[schema]].concat();
    match kind {
        Kind::Object(object) => {
            let fields = object.shape.iter().map(|(key, field)| {
                let shape = walk(field, &child_path(path, key), &nested);
                (key.clone(), shape)
            });
            ConfigFieldShape::Object(ConfigFieldShapeObject::new(
                meta.absent(),
                meta.null(),
                meta.visibility,
                meta.default.clone(),
                fields.collect(),
            ))
        }
        Kind::Array(item) => ConfigFieldShape::Array(Box::new(ConfigFieldShapeArray::new(
            meta.absent(),
            meta.null(),
            meta.visibility,
            meta.default.clone(),
            Box::new(walk(item, &format!("{path}[]"), &nested)),
        ))),
        // Enum and opaque key schemas cannot be described as arbitrary record keys. A string key with
        // one known regex (a catalog id, #335) is described by that rule's name; anything else is not.
        Kind::Record { key, value, .. } => {
            let key = key.node();
            let format = match key.kind {
                Kind::String => key_format(&key.checks),
                _ => Err(()),
            };
            let Ok(format) = format else {
                return meta.unsupported(kind);
            };
            let mut record = ConfigFieldShapeRecord::new(
                meta.absent(),
                meta.null(),
                meta.visibility,
                meta.default.clone(),
                Box::new(walk(value, &format!("{path}.<key>"), &nested)),
            );
            record.key_format = format.map(str::to_owned);
            // An environment map (#336): a literal or a secret reference per variable. The value shape
            // stays opaque; the hint lets a client that knows it pick references.
            record.value_kind = value
                .is(&ENV_VALUE_SCHEMA)
                .then_some(ConfigFieldShapeRecordValueKind::Env);
            ConfigFieldShape::Record(Box::new(record))
        }
        Kind::Tagged { tag, of, .. } => {
            let mut branches = indexmap::IndexMap::new();
            for branch in of {
                let Some(name) = only_tag(branch, tag) else {
                    return meta.unsupported(kind);
                };
                branches.insert(name.to_owned(), walk(branch, path, &nested));
            }
            ConfigFieldShape::Union(ConfigFieldShapeUnion::new(
                meta.absent(),
                meta.null(),
                meta.visibility,
                meta.default.clone(),
                tag.clone(),
                branches,
            ))
        }
        _ => match scalar_type(kind) {
            Some(scalar) => {
                let mut field = ConfigFieldDescription::new(path.to_owned(), scalar, meta.absent == Some(false));
                if meta.visibility == Visibility::NonSecret {
                    field.r#enum = match kind {
                        Kind::Enum(values) => Some(values.iter().map(text_of).collect()),
                        Kind::Literal(values) if scalar == ConfigFieldType::Enum => {
                            Some(values.iter().map(text_of).collect())
                        }
                        _ => None,
                    };
                    field.help = help(source, schema);
                }
                ConfigFieldShape::Scalar(ConfigFieldShapeScalar::new(
                    meta.absent(),
                    meta.null(),
                    meta.visibility,
                    meta.default.clone(),
                    field,
                ))
            }
            None => meta.unsupported(kind),
        },
    }
}

/// The one string that a union's branch has as its tag.
fn only_tag<'a>(branch: &'a Schema, tag: &str) -> Option<&'a str> {
    let Kind::Object(object) = &branch.node().kind else {
        return None;
    };
    match &object.field(tag)?.node().kind {
        Kind::Literal(values) => match &values[..] {
            [Value::String(name)] => Some(name),
            _ => None,
        },
        _ => None,
    }
}

fn scalar_type(kind: &Kind) -> Option<ConfigFieldType> {
    match kind {
        Kind::String => Some(ConfigFieldType::String),
        Kind::Number => Some(ConfigFieldType::Number),
        Kind::Boolean => Some(ConfigFieldType::Boolean),
        Kind::Enum(_) => Some(ConfigFieldType::Enum),
        Kind::Literal(values) if values.iter().all(Value::is_string) => Some(ConfigFieldType::Enum),
        Kind::Literal(values) => match values.first()? {
            Value::Number(_) => Some(ConfigFieldType::Number),
            Value::Bool(_) => Some(ConfigFieldType::Boolean),
            _ => None,
        },
        _ => None,
    }
}
