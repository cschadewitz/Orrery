//! packages/protocol/src/dashboard-signin.ts: the functions beside the generated types.

use orrery_js::{regexp, string};
use serde_json::Value;

/// The code's 8 characters, upper case and without the hyphen; `None` when it is no code.
pub fn normalize_sign_in_code(typed: &str) -> Option<String> {
    let shape = regexp!(
        r"^[23456789ABCDEFGHJKMNPQRSTUVWXYZ]{4}[- ]?[23456789ABCDEFGHJKMNPQRSTUVWXYZ]{4}$",
        "i"
    );
    if string::len(typed) > 16 || !shape.test(typed) {
        return None;
    }
    Some(typed.replace(['-', ' '], "").to_uppercase())
}

/// The code as it is shown: `ABCD-EFGH`.
pub fn format_sign_in_code(code: &str) -> String {
    let (head, tail) = code.split_at_checked(4).unwrap_or((code, ""));
    format!("{head}-{tail}")
}

/// `DashboardSignInRequestSchema`: "a request ends after it is made", at `expiresAt`.
pub fn sign_in_request_ends_after_it_is_made(row: &Value) -> bool {
    let at = |key: &str| row.get(key).and_then(Value::as_str).and_then(orrery_js::date::parse);
    // An unreadable time is `NaN` there, and `NaN <= x` is false.
    !matches!((at("expiresAt"), at("createdAt")), (Some(ends), Some(made)) if ends <= made)
}

/// `DashboardSignInPendingResultSchema`: "a code is listed once", at `requests`.
pub fn sign_in_codes_are_listed_once(list: &Value) -> bool {
    let rows = list.get("requests").and_then(Value::as_array);
    let codes: Vec<_> = rows.into_iter().flatten().filter_map(|row| row.get("code")).collect();
    (0..codes.len()).all(|i| !codes[..i].contains(&codes[i]))
}

#[cfg(test)]
mod tests {
    //! packages/protocol/test/dashboard-signin.test.ts, the case about codes. The cases about what
    //! each schema takes are the schemas' own.

    use super::*;
    use crate::DASHBOARD_SIGNIN_CODE_ALPHABET;
    use serde_json::json;

    #[test]
    fn draws_codes_from_31_unambiguous_characters_and_reads_one_however_it_is_typed() {
        assert_eq!(DASHBOARD_SIGNIN_CODE_ALPHABET.len(), 31);
        for ambiguous in "01ILO".chars() {
            assert!(!DASHBOARD_SIGNIN_CODE_ALPHABET.contains(ambiguous));
        }
        for typed in ["K7QM-4XRT", "k7qm-4xrt", "K7QM4XRT", "k7qm 4xrt"] {
            assert_eq!(normalize_sign_in_code(typed).as_deref(), Some("K7QM4XRT"));
        }
        let long = "x".repeat(40);
        for typed in [
            "K7QM-4XR0",
            "K7QM--4XRT",
            "K7QM-4XRTT",
            "",
            " K7QM4XRT",
            "K7QM_4XRT",
            &long,
        ] {
            assert_eq!(normalize_sign_in_code(typed), None, "{typed}");
        }
        assert_eq!(format_sign_in_code("K7QM4XRT"), "K7QM-4XRT");
    }

    #[test]
    fn a_request_ends_after_it_is_made_and_its_code_is_listed_once() {
        let row = |code: &str, ends: &str| json!({ "code": code, "createdAt": "2026-12-11T10:00:00.000Z", "expiresAt": ends });
        let good = row("K7QM-4XRT", "2026-12-11T10:05:00.000Z");
        assert!(sign_in_request_ends_after_it_is_made(&good));
        assert!(!sign_in_request_ends_after_it_is_made(&row(
            "K7QM-4XRT",
            "2026-12-11T10:00:00.000Z"
        )));
        assert!(sign_in_codes_are_listed_once(&json!({ "requests": [good] })));
        assert!(!sign_in_codes_are_listed_once(&json!({ "requests": [good, good] })));
    }
}
