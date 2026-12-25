//! packages/protocol/src/read-projections.ts: the strict decoding that every read facade shares, and
//! the checks of its schemas. The limits and row shapes are generated.

use orrery_js::json::{Exotic, Value};
use orrery_js::number::MAX_SAFE_INTEGER;
use orrery_schema::{Function, Segment, ZodError};


pub use crate::generated::read_projections::*;

orrery_schema::string_enum! {
    /// Why a body or a packet was refused. Fixed words: safe to log and to show.
    pub enum ProjectionRejectReason {
        TooLarge = "too-large",
        InvalidUtf8 = "invalid-utf8",
        InvalidJson = "invalid-json",
        DuplicateKey = "duplicate-key",
        NonfiniteNumber = "nonfinite-number",
        TooDeep = "too-deep",
        SchemaMajor = "schema-major",
        UnknownKind = "unknown-kind",
        UnexpectedKind = "unexpected-kind",
        ProtocolMajor = "protocol-major",
        TextTooLarge = "text-too-large",
        Invalid = "invalid",
    }
}

/// A refusal: the reason, and the path when there is one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectionRefusal {
    pub reason: ProjectionRejectReason,
    /// Where an `invalid` value sits, as dotted member names and indices. Never the value.
    pub path: Option<String>,
}

impl From<ProjectionRejectReason> for ProjectionRefusal {
    fn from(reason: ProjectionRejectReason) -> Self {
        ProjectionRefusal { reason, path: None }
    }
}

/// A schema failure as a refusal: `invalid`, at the first issue's path. Never the value.
impl From<ZodError> for ProjectionRefusal {
    fn from(error: ZodError) -> Self {
        ProjectionRefusal {
            reason: ProjectionRejectReason::Invalid,
            path: error.issues.first().map(|issue| {
                let keys: Vec<String> = issue.path.iter().map(Segment::to_string).collect();
                keys.join(".")
            }),
        }
    }
}

pub type ProjectionDecodeResult<T> = Result<T, ProjectionRefusal>;

/// The depth and number rules for a value that was not decoded from bounded bytes.
pub fn projection_out_of_bounds(value: &Value) -> Option<ProjectionRejectReason> {
    out_of_bounds(value, 0, PROJECTION_MAX_DEPTH)
}

pub(crate) fn out_of_bounds(value: &Value, depth: i64, max_depth: i64) -> Option<ProjectionRejectReason> {
    if depth > max_depth {
        return Some(ProjectionRejectReason::TooDeep);
    }
    match value {
        Value::Array(items) => items.iter().find_map(|item| out_of_bounds(item, depth + 1, max_depth)),
        Value::Object(members) => match Exotic::of(value) {
            Some(Exotic::NaN | Exotic::Infinity | Exotic::NegativeInfinity) => {
                Some(ProjectionRejectReason::NonfiniteNumber)
            }
            _ => members
                .values()
                .find_map(|item| out_of_bounds(item, depth + 1, max_depth)),
        },
        _ => None,
    }
}

/// An own member of a plain object, or `None`: never an array's.
pub fn projection_member<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    value?.as_object()?.get(key)
}

/// A well-formed major that is simply not `supported`: a version mismatch, not a malformed packet.
pub fn projection_other_major(value: Option<&Value>, supported: i64) -> bool {
    let major = value.and_then(Value::as_f64);
    major.is_some_and(|major| {
        major.fract() == 0.0 && (0.0..=MAX_SAFE_INTEGER as f64).contains(&major) && major != supported as f64
    })
}

/// An omitted list is empty.
pub(crate) fn omitted_is_empty(completeness: &Value, rows: &Value) -> bool {
    completeness != "omitted" || rows.as_array().is_none_or(Vec::is_empty)
}

pub(crate) fn seq_needs_its_run(params: &Value) -> bool {
    params.get("seq").is_none() || params.get("runId").is_some()
}

pub(crate) static FUNCTIONS: &[Function] = &[
    Function::is(
        "protocol/src/read-projections.ts#ProjectionRunSchema",
        "0eb631813e12022c",
        |run| omitted_is_empty(&run["detailCompleteness"]["artifacts"], &run["artifacts"]),
    ),
    Function::is(
        "protocol/src/read-projections.ts#ProjectionRunSchema.2",
        "087402f23262ad44",
        |run| omitted_is_empty(&run["detailCompleteness"]["steps"], &run["steps"]),
    ),
    Function::is(
        "protocol/src/read-projections.ts#ProjectionAttentionItemSchema",
        "5aa99556e37e7d11",
        |item| omitted_is_empty(&item["evidence"]["completeness"], &item["evidence"]["artifactIds"]),
    ),
    Function::is(
        "protocol/src/read-projections.ts#ProjectionGenericAttentionItemSchema",
        "2af8f84b220dfd6b",
        |source| {
            !source
                .as_str()
                .is_some_and(|source| PROJECTION_ATTENTION_SOURCES.contains(&source))
        },
    ),
    Function::is_given(
        "protocol/src/read-projections.ts#projectionInvalidation",
        "beced39dcf55dab4",
        |params, given| {
            let per_run = given.value("perRun").as_array();
            params.get("runId").is_none() || per_run.is_some_and(|named| named.contains(&params["collection"]))
        },
    ),
    Function::is(
        "protocol/src/read-projections.ts#projectionInvalidation.2",
        "14826140bd8ac890",
        seq_needs_its_run,
    ),
];

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn refuses_a_value_nested_past_the_depth_or_holding_a_number_no_double_has() {
        let nested = |depth: usize| (0..depth).fold(json!(1), |value, _| json!([value]));
        assert_eq!(projection_out_of_bounds(&nested(16)), None);
        assert_eq!(
            projection_out_of_bounds(&nested(17)),
            Some(ProjectionRejectReason::TooDeep)
        );
        let endless = json!({ "data": { "count": Exotic::Infinity.into_value() } });
        let nonfinite = Some(ProjectionRejectReason::NonfiniteNumber);
        assert_eq!(projection_out_of_bounds(&endless), nonfinite);
    }

    #[test]
    fn tells_another_major_from_a_malformed_one() {
        for (major, other) in [
            (json!(1), false),
            (json!(2), true),
            (json!(0), true),
            (json!(1.5), false),
            (json!(-1), false),
            (json!("2"), false),
        ] {
            assert_eq!(projection_other_major(Some(&major), 1), other, "{major}");
        }
        assert!(!projection_other_major(None, 1));
    }
}
