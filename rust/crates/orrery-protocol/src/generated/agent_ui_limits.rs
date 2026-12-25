//! Generated from packages/protocol/src/agent-ui-limits.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;

/// The type of [`UI_SPEC_VERSION`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiSpecVersion {
    pub major: i64,
    pub minor: i64,
}

/// The spec version this build reads and writes. A reader refuses any other `major`. Minor 1
/// (#1976) added the time buckets and the two embedded graphs; `UI_SPEC_MINORS` says what each
/// minor added.
pub const UI_SPEC_VERSION: UiSpecVersion = UiSpecVersion { major: 1, minor: 1 };

/// The type of [`UI_LIMITS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiLimits {
    pub spec_bytes: i64,
    pub nodes: i64,
    pub depth: i64,
    pub bindings: i64,
    pub columns: i64,
    pub rows: i64,
    pub rows_default: i64,
    pub drawn_rows: i64,
    pub groups: i64,
    pub pairs: i64,
    pub grid_columns: i64,
    pub grid_nesting: i64,
    pub notes: i64,
    pub graphs: i64,
    pub time_buckets: i64,
    pub note_chars: i64,
    pub note_lines: i64,
    pub title_chars: i64,
    pub summary_chars: i64,
    pub label_chars: i64,
    pub empty_chars: i64,
    pub noun_chars: i64,
    pub id_chars: i64,
    pub ref_chars: i64,
    pub filter_values: i64,
    pub issues: i64,
}

pub const UI_LIMITS: UiLimits = UiLimits {
    spec_bytes: 65_536,
    nodes: 200,
    depth: 8,
    bindings: 16,
    columns: 8,
    rows: 100,
    rows_default: 50,
    drawn_rows: 1_000,
    groups: 20,
    pairs: 12,
    grid_columns: 4,
    grid_nesting: 2,
    notes: 6,
    graphs: 4,
    time_buckets: 30,
    note_chars: 600,
    note_lines: 8,
    title_chars: 80,
    summary_chars: 200,
    label_chars: 80,
    empty_chars: 120,
    noun_chars: 40,
    id_chars: 64,
    ref_chars: 200,
    filter_values: 16,
    issues: 50,
};

/// The type of [`UI_DATA_LIMITS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiDataLimits {
    pub binding_bytes: i64,
    pub result_bytes: i64,
    pub cell_chars: i64,
    pub calls_per_minute: i64,
}

/// What a binding's answer is bounded by (`ui.data.query`, #1968).
pub const UI_DATA_LIMITS: UiDataLimits = UiDataLimits {
    binding_bytes: 65_536,
    result_bytes: 262_144,
    cell_chars: 200,
    calls_per_minute: 60,
};

/// The field every `rows` binding has beside its source's own: how many rows match.
pub const UI_COUNT_FIELD: &str = "$count";

/// The relative windows a binding may filter by. The daemon resolves one against its own clock
/// when the binding is queried; a spec never holds an instant.
pub const UI_WINDOWS: &[&str] = &["PT1H", "P1D", "P7D", "P30D"];

/// Spec 1.1 (#1976): the windows a count over time may cover, and the bucket each is cut into.
/// A day is counted by the hour, a week and thirty days by the day. The pairs are fixed here, so
/// a spec chooses a window and never a bucket width, an axis or an instant, and no window makes
/// more than `UI_LIMITS.timeBuckets` buckets.
pub const UI_TIME_WINDOWS: &[&str] = &["P1D", "P7D", "P30D"];

/// Spec 1.1: which instant of a run a count over time buckets it by.
pub const UI_TIME_FIELDS: &[&str] = &["created", "finished"];

orrery_schema::string_enum! {
    pub enum UiWindow {
        PT1H = "PT1H",
        P1D = "P1D",
        P7D = "P7D",
        P30D = "P30D",
    }
}

orrery_schema::string_enum! {
    pub enum UiTimeWindow {
        P1D = "P1D",
        P7D = "P7D",
        P30D = "P30D",
    }
}

orrery_schema::string_enum! {
    pub enum UiTimeField {
        Created = "created",
        Finished = "finished",
    }
}

/// A node id or a binding id: what feedback and compare anchor to.
pub type UiId = String;

/// A field of a data source, or `$count`: the number of rows a binding matches.
pub type UiFieldName = String;

/// An id a binding's params name: a run, a plan (or its key), a workflow, a request, a work item.
pub type UiRefId = String;

/// `UiIdSchema`
pub static UI_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 1316);
/// `UiFieldNameSchema`
pub static UI_FIELD_NAME_SCHEMA: Schema = Schema::at(&super::GRAPH, 1317);
/// `UiRefIdSchema`
pub static UI_REF_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 1318);
/// `UiWindowSchema`
pub static UI_WINDOW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1319);
/// `UiTimeWindowSchema`
pub static UI_TIME_WINDOW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1320);
/// `UiTimeFieldSchema`
pub static UI_TIME_FIELD_SCHEMA: Schema = Schema::at(&super::GRAPH, 1321);
