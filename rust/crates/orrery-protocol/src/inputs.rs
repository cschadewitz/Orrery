//! From packages/protocol/src/inputs.ts.

use serde_json::Value;

/// Revision run ids are unique.
pub fn unique_run_ids(ids: &Value) -> bool {
    let ids = ids.as_array().map(Vec::as_slice).unwrap_or_default();
    ids.iter()
        .enumerate()
        .all(|(index, id)| !ids.iter().take(index).any(|earlier| earlier == id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_repeated_run_id_is_refused() {
        assert!(unique_run_ids(&json!(["a", "b"])));
        assert!(!unique_run_ids(&json!(["a", "b", "a"])));
    }
}
