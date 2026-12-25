//! Artifact field lookup shared by decision sources and deliverable validation, from
//! packages/engine/src/executors/artifact-field.ts.

use std::borrow::Cow;

use orrery_base::Json;
use orrery_core::util::path_get::path_get;

/// An exact top-level key wins when both it and a nested path exist.
pub fn artifact_field_get<'a>(data: &'a Json, field: &str) -> Option<Cow<'a, Json>> {
    data.get(field).map(Cow::Borrowed).or_else(|| path_get(data, field))
}
