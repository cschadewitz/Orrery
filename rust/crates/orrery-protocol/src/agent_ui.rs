//! Agent-designed UI over the daemon, from packages/protocol/src/agent-ui.ts (protocol 2.140 to 2.145,
//! #1965, #1967, #1968, #1972, #1973 and #1976; incubating flag `agent-ui`, ADR 0016).
//!
//! What a view may be made of (2.140, `ui.read`):
//! - `ui.catalog`: both catalogs as JSON Schema (the component kinds with their props, the data sources
//!   with their params and typed fields), the limits, the spec version the daemon accepts and one worked
//!   example. A designer, person or agent, designs against exactly what this daemon will accept.
//! - `ui.views.validate`: [`crate::validate_ui_spec`] over the wire. It answers the parsed spec with any
//!   warnings, or the issues to fix. It stores nothing and reads no data.
//!
//! Proposing and keeping are different grants (ADR 0016 "Authority"). A caller that holds `ui.read` and
//! `ui.propose` and not `ui.manage` can add a draft or a revision and can do nothing else to a view: the
//! daemon's guard refuses the rest. The daemon records a revision as a `person`'s only when the call it
//! verified holds `ui.manage` and came from the person's own client, and as an `agent`'s otherwise. No
//! params say who wrote a revision or how it arrived, and the strict params refuse a key that tries.
//!
//! A view belongs to the principal whose credential saved it. No params name an owner, and a view that is
//! another principal's answers exactly as one that does not exist: `UI_VIEW_INVALID` with
//! `details.reason: "missing"`.
//!
//! A spec travels as plain JSON in both directions, never as a typed tree: the side that receives one runs
//! the validator itself before it uses it.
//!
//! The methods, params and results are generated; the TypeScript has a comment on each.

use std::sync::LazyLock;

use orrery_js::json;
use serde_json::Value;

use crate::ProtocolVersion;
use crate::agent_ui_catalog::{
    UI_COMPONENTS, UI_DATA_SHAPES, UI_DATA_SOURCES, UI_ID_KINDS, UI_SPEC_MINORS, UiComponentDefinition,
    UiDataSourceDefinition, UiFieldType, UiPresentation, UiShapeDefinition, ui_props_json_schema,
};
use crate::agent_ui_example::UI_EXAMPLE_SPEC;
use crate::agent_ui_limits::{UI_COUNT_FIELD, UI_DATA_LIMITS, UI_LIMITS, UI_SPEC_VERSION, UI_WINDOWS};
pub use crate::generated::agent_ui::*;

/// The methods each grant of agent-designed UI covers; every method needs exactly one.
pub const UI_METHOD_GRANTS: &[(&str, &[&[&str]])] = &[
    (
        "ui.read",
        &[UI_CATALOG_METHODS, UI_VIEW_READ_METHODS, UI_FEEDBACK_READ_METHODS],
    ),
    ("ui.propose", &[UI_PROPOSE_METHODS]),
    ("ui.manage", &[UI_MANAGE_METHODS]),
    ("ui.data.read", &[UI_DATA_METHODS]),
];

/// The methods that `grant` covers.
pub fn ui_granted_methods(grant: &str) -> impl Iterator<Item = &'static str> {
    let granted = UI_METHOD_GRANTS.iter().filter(move |(name, _)| *name == grant);
    granted.flat_map(|(_, lists)| lists.iter().flat_map(|list| list.iter().copied()))
}

fn words(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

fn catalog_component(definition: &UiComponentDefinition) -> UiCatalogComponent {
    UiCatalogComponent {
        kind: definition.kind.to_owned(),
        since: definition.since,
        summary: definition.summary.to_owned(),
        children: definition.children,
        data: definition
            .data
            .map(|shapes| shapes.iter().map(|shape| shape.as_str().to_owned()).collect()),
        props: ui_props_json_schema(definition.props).into_iter().collect(),
    }
}

fn catalog_shape(shape: &UiShapeDefinition) -> UiCatalogShape {
    let field = |field: &crate::agent_ui_catalog::UiFieldDefinition| UiCatalogField {
        r#type: field.r#type.as_str().to_owned(),
        id_kind: field.id_kind.map(|kind| kind.as_str().to_owned()),
        description: field.description.to_owned(),
    };
    UiCatalogShape {
        fields: shape.fields.iter().map(|of| (of.name.to_owned(), field(of))).collect(),
        max: shape.max,
        default: shape.default,
        key: shape.key.map(str::to_owned),
    }
}

fn catalog_source(definition: &UiDataSourceDefinition) -> UiCatalogSource {
    UiCatalogSource {
        id: definition.id.to_owned(),
        since: definition.since,
        summary: definition.summary.to_owned(),
        method: definition.method.to_owned(),
        permission: definition.permission.to_owned(),
        params: ui_props_json_schema(definition.params).into_iter().collect(),
        shapes: definition
            .shapes
            .iter()
            .map(|(name, shape)| (name.as_str().to_owned(), catalog_shape(shape)))
            .collect(),
        refresh_on: words(definition.refresh_on),
    }
}

fn numbers(limits: &[(&str, i64)]) -> indexmap::IndexMap<String, f64> {
    limits
        .iter()
        .map(|(name, limit)| ((*name).to_owned(), *limit as f64))
        .collect()
}

/// Both catalogs as data: what `ui.catalog` answers, without its `asOf`. Built once; the registries do not
/// change while a process runs.
pub fn ui_catalog() -> &'static UiCatalogBody {
    static BODY: LazyLock<UiCatalogBody> = LazyLock::new(build_catalog);
    &BODY
}

fn build_catalog() -> UiCatalogBody {
    let presentations = |r#type: &UiFieldType| {
        let shown_as = r#type.presentations().iter().copied().map(UiPresentation::as_str);
        (r#type.as_str().to_owned(), shown_as.map(str::to_owned).collect())
    };
    let example: UiSpecJson = match json::parse(UI_EXAMPLE_SPEC) {
        Ok(Value::Object(spec)) => spec.into_iter().collect(),
        // The file is part of this build, and a test reads it.
        Ok(_) | Err(_) => UiSpecJson::default(),
    };
    UiCatalogBody {
        spec: ProtocolVersion {
            major: UI_SPEC_VERSION.major,
            minor: UI_SPEC_VERSION.minor,
        },
        minors: UI_SPEC_MINORS
            .iter()
            .map(|entry| UiCatalogBodyMinors {
                minor: entry.minor,
                added: entry.added.to_owned(),
            })
            .collect(),
        limits: numbers(&[
            ("specBytes", UI_LIMITS.spec_bytes),
            ("nodes", UI_LIMITS.nodes),
            ("depth", UI_LIMITS.depth),
            ("bindings", UI_LIMITS.bindings),
            ("columns", UI_LIMITS.columns),
            ("rows", UI_LIMITS.rows),
            ("rowsDefault", UI_LIMITS.rows_default),
            ("drawnRows", UI_LIMITS.drawn_rows),
            ("groups", UI_LIMITS.groups),
            ("pairs", UI_LIMITS.pairs),
            ("gridColumns", UI_LIMITS.grid_columns),
            ("gridNesting", UI_LIMITS.grid_nesting),
            ("notes", UI_LIMITS.notes),
            ("graphs", UI_LIMITS.graphs),
            ("timeBuckets", UI_LIMITS.time_buckets),
            ("noteChars", UI_LIMITS.note_chars),
            ("noteLines", UI_LIMITS.note_lines),
            ("titleChars", UI_LIMITS.title_chars),
            ("summaryChars", UI_LIMITS.summary_chars),
            ("labelChars", UI_LIMITS.label_chars),
            ("emptyChars", UI_LIMITS.empty_chars),
            ("nounChars", UI_LIMITS.noun_chars),
            ("idChars", UI_LIMITS.id_chars),
            ("refChars", UI_LIMITS.ref_chars),
            ("filterValues", UI_LIMITS.filter_values),
            ("issues", UI_LIMITS.issues),
        ]),
        data_limits: numbers(&[
            ("bindingBytes", UI_DATA_LIMITS.binding_bytes),
            ("resultBytes", UI_DATA_LIMITS.result_bytes),
            ("cellChars", UI_DATA_LIMITS.cell_chars),
            ("callsPerMinute", UI_DATA_LIMITS.calls_per_minute),
        ]),
        presentations: UiFieldType::ALL.iter().map(presentations).collect(),
        id_kinds: words(UI_ID_KINDS),
        shapes: words(UI_DATA_SHAPES),
        windows: words(UI_WINDOWS),
        count_field: UI_COUNT_FIELD.to_owned(),
        components: UI_COMPONENTS.iter().map(catalog_component).collect(),
        sources: UI_DATA_SOURCES.iter().map(catalog_source).collect(),
        example,
    }
}

// ---------------------------------------------------------------- refinements

/// `addresses` of a save: a revision addresses a comment once.
pub fn ui_addresses_once(ids: &Value) -> bool {
    let ids = ids.as_array().map_or(&[][..], Vec::as_slice);
    ids.iter().enumerate().all(|(at, id)| !ids[..at].contains(id))
}

/// `ui.views.save` and `propose_ui_view`: `viewId` and `expectedRevision` come together to add a
/// revision, or neither to create a view.
pub fn ui_save_names_a_revision_or_none(params: &Value) -> bool {
    params.get("viewId").is_some() == params.get("expectedRevision").is_some()
}

/// `ui.views.save` and `propose_ui_view`: only a new revision of a view addresses comments; a new view has
/// none.
pub fn ui_save_addresses_a_view(params: &Value) -> bool {
    params.get("addresses").is_none() || params.get("viewId").is_some()
}

#[cfg(test)]
mod tests;
