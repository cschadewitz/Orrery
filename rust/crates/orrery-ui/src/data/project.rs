//! Projection by allowlist (#1968): a read model's row becomes the cells its catalog entry
//! declares, and nothing else. A field the entry does not name never leaves the daemon through a
//! view, whatever the read model holds beside it.
//!
//! Every cell is typed by the catalog and checked here: an id is `{ id, name? }`, a status is one
//! of the eight, a time parses, a count is a whole number. A value that does not fit its type is
//! left out rather than passed along, and every name and machine word goes through `ui_inert_text`
//! (NFC, invisible characters out, one line, cut to a bound), so a string the engine recorded from
//! somewhere else is drawn as inert text.

use indexmap::IndexMap;
use orrery_base::Json;
use orrery_js::{date, number, string};
use orrery_protocol::agent_ui_catalog::{UiDerive, UiFieldDefinition, UiFieldType, UiShapeDefinition};
use orrery_protocol::{
    AGENT_HEALTH_STATES, DISPLAY_STATUSES, ITEM_CLASSIFICATIONS, UiCellValue, UiCellValueId, UiResultField, UiRow,
    ui_inert_text,
};

/// The longest id a cell carries (`UiCellValueSchema`). A longer one is not an id Orrery minted.
const ID_MAX: usize = 512;
/// The longest instant a cell carries; an ISO 8601 time is far shorter.
const TIME_MAX: usize = 64;

/// The value at a dotted path of own, plain properties; `None` when any step is missing.
pub fn value_at<'a>(model: &'a Json, path: &str) -> Option<&'a Json> {
    path.split('.')
        .try_fold(model, |value, key| value.as_object()?.get(key))
}

/// `value` as the cell of a field of type `type`, or `None` when it does not fit. `name` is what the
/// object an id names is called.
pub fn typed_cell(r#type: UiFieldType, value: Option<&Json>, name: Option<&Json>) -> Option<UiCellValue> {
    let value = value?;
    let one_of = |words: &[&str]| {
        value
            .as_str()
            .filter(|word| words.contains(word))
            .map(|word| UiCellValue::String(word.to_owned()))
    };
    match r#type {
        UiFieldType::Id => {
            let id = value
                .as_str()
                .filter(|id| !id.is_empty() && string::len(id) <= ID_MAX)?;
            let label = name
                .and_then(Json::as_str)
                .map(ui_inert_text)
                .filter(|label| !label.is_empty());
            Some(UiCellValue::Id(UiCellValueId {
                id: id.to_owned(),
                name: label,
            }))
        }
        UiFieldType::Status => one_of(DISPLAY_STATUSES),
        UiFieldType::Health => one_of(AGENT_HEALTH_STATES),
        UiFieldType::Schedule => one_of(ITEM_CLASSIFICATIONS),
        UiFieldType::Time => {
            let time = value
                .as_str()
                .filter(|time| string::len(time) <= TIME_MAX && date::parse(time).is_some())?;
            Some(UiCellValue::String(time.to_owned()))
        }
        UiFieldType::Duration => value
            .as_f64()
            .filter(|ms| ms.is_finite() && *ms >= 0.0)
            .map(UiCellValue::Number),
        UiFieldType::Count => value
            .as_f64()
            .filter(|count| number::is_safe_integer(*count) && *count >= 0.0)
            .map(UiCellValue::Number),
        UiFieldType::Machine | UiFieldType::Text => {
            let text = ui_inert_text(value.as_str()?);
            (!text.is_empty()).then_some(UiCellValue::String(text))
        }
    }
}

/// One declared field of `model`, read where the catalog says it is.
fn cell_of(field: &UiFieldDefinition, model: &Json) -> Option<UiCellValue> {
    let value = value_at(model, field.from?);
    if field.derive == Some(UiDerive::Length) {
        return Some(UiCellValue::Number(value?.as_array()?.len() as f64));
    }
    typed_cell(
        field.r#type,
        value,
        field.name_from.and_then(|path| value_at(model, path)),
    )
}

/// `model` through the shape's allowlist: only declared fields, only values that fit their type.
pub fn project_row(shape: &UiShapeDefinition, model: &Json) -> UiRow {
    shape
        .fields
        .iter()
        .filter_map(|field| Some((field.name.to_owned(), Some(cell_of(field, model)?))))
        .collect()
}

/// A shape's fields as an answer describes them: the type of each, and what an id names.
pub fn result_fields(shape: &UiShapeDefinition) -> IndexMap<String, UiResultField> {
    let described = |field: &UiFieldDefinition| UiResultField {
        r#type: field.r#type.as_str().to_owned(),
        id_kind: field.id_kind.map(|kind| kind.as_str().to_owned()),
    };
    shape
        .fields
        .iter()
        .map(|field| (field.name.to_owned(), described(field)))
        .collect()
}
