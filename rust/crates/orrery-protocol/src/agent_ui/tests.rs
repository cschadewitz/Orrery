//! From packages/protocol/test/agent-ui-catalog.test.ts, with the whole body and what the resolvers read
//! compared with the TypeScript's.

use orrery_vectors::Answer;
use serde_json::json;

use super::*;
use crate::agent_ui_catalog::{
    UI_COMPONENT_KINDS, UI_DATA_SOURCE_IDS, UI_FIELD_TYPES, UI_KIND_PATTERN, UI_LIST_STATUS_TYPES, UI_PRESENTATIONS,
    UI_SOURCE_PATTERN, UiDerive, ui_component, ui_data_source,
};
use crate::agent_ui_limits::{UI_TIME_FIELDS, UI_TIME_WINDOWS, UiTimeWindow, UiWindow};
use crate::{NewerMinor, validate_ui_spec};

#[test]
fn the_body_is_the_typescripts_byte_for_byte() {
    orrery_vectors::load("protocol/agent_ui.catalog").check(|_| Answer::Output(json::stringify(ui_catalog())));
    assert!(std::ptr::eq(ui_catalog(), ui_catalog()));
    // Small enough to hand to a model whole.
    assert!(json::stringify(ui_catalog()).len() < 48 * 1024);
}

#[test]
fn the_resolvers_read_the_same_paths() {
    let vectors = orrery_vectors::load("protocol/agent_ui.fields");
    assert_eq!(vectors.cases().len(), UI_DATA_SOURCES.len());
    vectors.check(|case| {
        let source = ui_data_source(&case.input::<String>()).unwrap();
        let shapes: Vec<Value> = source
            .shapes
            .iter()
            .map(|(name, shape)| {
                let fields: Vec<Value> = shape
                    .fields
                    .iter()
                    .map(|field| {
                        let derive = field.derive.map(|derive| match derive {
                            UiDerive::Length => "length",
                            UiDerive::Count => "count",
                        });
                        json!([field.name, field.from, field.name_from, derive])
                    })
                    .collect();
                let subject = shape
                    .subject
                    .map(|subject| json!([subject.id_kind.as_str(), subject.from, subject.workflow_from]));
                json!({ "shape": name.as_str(), "fields": fields, "subject": subject, "keyPaths": shape.key_paths })
            })
            .collect();
        Answer::Output(json::stringify(&shapes))
    });
}

#[test]
fn the_registries_hold_the_ids_the_generated_lists_name() {
    let kinds: Vec<&str> = UI_COMPONENTS.iter().map(|component| component.kind).collect();
    assert_eq!(kinds, UI_COMPONENT_KINDS);
    let ids: Vec<&str> = UI_DATA_SOURCES.iter().map(|source| source.id).collect();
    assert_eq!(ids, UI_DATA_SOURCE_IDS);
    assert!(kinds.iter().all(|kind| UI_KIND_PATTERN.test(kind)));
    assert!(ids.iter().all(|id| UI_SOURCE_PATTERN.test(id)));
    for absent in [
        "button",
        "link",
        "image",
        "input",
        "form",
        "html",
        "markdown",
        "dialog",
        "menu",
        "tabs",
        "icon",
        "iframe",
        "chart",
        "canvas",
        "svg",
        "constructor",
        "toString",
        "__proto__",
        "hasOwnProperty",
    ] {
        assert!(ui_component(absent).is_none(), "{absent}");
        assert!(ui_data_source(absent).is_none(), "{absent}");
    }
    for minor in UI_SPEC_MINORS {
        assert!(minor.minor <= UI_SPEC_VERSION.minor);
    }
    assert!(
        UI_COMPONENTS
            .iter()
            .all(|component| component.since <= UI_SPEC_VERSION.minor)
    );
    assert!(
        UI_DATA_SOURCES
            .iter()
            .all(|source| source.since <= UI_SPEC_VERSION.minor)
    );
}

#[test]
fn gives_every_field_type_its_presentations_and_no_presentation_to_two_types() {
    let types: Vec<&str> = UiFieldType::ALL.iter().map(|r#type| r#type.as_str()).collect();
    assert_eq!(types, UI_FIELD_TYPES);
    let mut used: Vec<&str> = UiFieldType::ALL
        .iter()
        .flat_map(|r#type| r#type.presentations())
        .map(|presentation| presentation.as_str())
        .collect();
    let mut all = UI_PRESENTATIONS.to_vec();
    used.sort_unstable();
    all.sort_unstable();
    assert_eq!(used, all);
    // The validator writes these as an array of its own.
    assert_eq!(UI_LIST_STATUS_TYPES, ["status", "health", "schedule"]);
}

/// The lists of words that a param takes are written out in the catalog; each is one of the generated
/// enumerations.
#[test]
fn takes_closed_params() {
    use crate::agent_ui_catalog::UiPropSchema;
    use crate::{DisplayStatus, InputKind, ItemClassification};
    use orrery_model::generated::{model_plan::DependencyStatus, model_request::WorkItemStatus, model_run::RunOutcome};

    fn all<T: AsRef<str>>(values: &[T]) -> Vec<&str> {
        values.iter().map(AsRef::as_ref).collect()
    }
    let known = [
        all(DisplayStatus::ALL),
        all(InputKind::ALL),
        all(ItemClassification::ALL),
        all(DependencyStatus::ALL),
        all(WorkItemStatus::ALL),
        all(RunOutcome::ALL),
        UI_WINDOWS.to_vec(),
        UI_TIME_WINDOWS.to_vec(),
        UI_TIME_FIELDS.to_vec(),
    ];
    for source in UI_DATA_SOURCES {
        for param in source.params {
            match param.schema {
                UiPropSchema::Boolean | UiPropSchema::RefId => {}
                UiPropSchema::OneOf(values) | UiPropSchema::OneOrMore(values) => {
                    assert!(
                        known.iter().any(|known| known == values),
                        "{}.{}",
                        source.id,
                        param.name
                    );
                }
                other => panic!("{}.{} takes open values: {other:?}", source.id, param.name),
            }
        }
    }
}

#[test]
fn fixes_a_bucket_for_every_window_a_count_over_time_may_cover() {
    for window in UiTimeWindow::ALL {
        let cut = window.buckets();
        let whole = UiWindow::parse(window.as_str()).unwrap();
        assert_eq!(cut.bucket_ms * cut.buckets, whole.ms(), "{window}");
        assert!(cut.buckets <= UI_LIMITS.time_buckets, "{window}");
        assert!([3_600_000, 86_400_000].contains(&cut.bucket_ms), "{window}");
    }
    assert_eq!(UiWindow::PT1H.ms(), 3_600_000);
    assert_eq!(UiWindow::P7D.ms(), 7 * 24 * 3600 * 1000);
}

#[test]
fn hands_out_an_example_this_same_build_accepts() {
    let example = json::to_value(&ui_catalog().example);
    let read = validate_ui_spec(&example, NewerMinor::Refuse).unwrap();
    assert_eq!(read.warnings, []);
    assert_eq!(json::to_value(&read.spec), example);
}

#[test]
fn a_save_adds_a_revision_or_creates_a_view() {
    let save = |params: Value| ui_save_names_a_revision_or_none(&params) && ui_save_addresses_a_view(&params);
    assert!(save(json!({ "spec": {} })));
    assert!(save(
        json!({ "spec": {}, "viewId": "view_1", "expectedRevision": 1, "addresses": ["vev_1"] })
    ));
    assert!(!save(json!({ "spec": {}, "viewId": "view_1" })));
    assert!(!save(json!({ "spec": {}, "expectedRevision": 1 })));
    assert!(!save(json!({ "spec": {}, "addresses": ["vev_1"] })));
    assert!(ui_addresses_once(&json!(["a", "b"])));
    assert!(!ui_addresses_once(&json!(["a", "b", "a"])));
}
