//! Requests, from packages/core/src/model/request.ts. The interfaces of submission are in
//! `submission`.

use serde_json::Value;

use crate::SUBMISSION_CORRELATION_VAR;

/// `request` and the admission correlation are supplied by the submission service.
pub fn leaves_service_vars_alone(vars: &Value) -> bool {
    vars.get("request").is_none() && vars.get(SUBMISSION_CORRELATION_VAR).is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_caller_cannot_supply_the_services_vars() {
        assert!(leaves_service_vars_alone(&json!({ "a": 1 })));
        assert!(!leaves_service_vars_alone(&json!({ "request": null })));
        assert!(!leaves_service_vars_alone(&json!({ "__orcaAdmissionId": "x" })));
    }
}
