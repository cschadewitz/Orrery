//! packages/protocol/src/dashboard-signin.ts: the functions beside the generated types.

use orrery_js::json::Value;
use orrery_js::{regexp, string};
use orrery_schema::Function;

pub use crate::generated::dashboard_signin::*;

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

fn is_listed_once(codes: &[&Value]) -> bool {
    (0..codes.len()).all(|i| !codes[..i].contains(&codes[i]))
}

pub(crate) static FUNCTIONS: &[Function] = &[
    Function::issues(
        "protocol/src/dashboard-signin.ts#DashboardSignInRequestSchema",
        "339b0603250d1c0b",
        |row, ctx| {
            let at = |key: &str| row[key].as_str().and_then(orrery_js::date::parse);
            // An unreadable time is `NaN` there, and `NaN <= x` is false.
            if at("expiresAt")
                .zip(at("createdAt"))
                .is_some_and(|(ends, made)| ends <= made)
            {
                ctx.add_issue(["expiresAt"], "a request ends after it is made");
            }
        },
    ),
    Function::issues(
        "protocol/src/dashboard-signin.ts#DashboardSignInPendingResultSchema",
        "7189a5d580531a1a",
        |list, ctx| {
            let rows = list["requests"].as_array().into_iter().flatten();
            let codes: Vec<&Value> = rows.map(|row| &row["code"]).collect();
            if !is_listed_once(&codes) {
                ctx.add_issue(["requests"], "a code is listed once");
            }
        },
    ),
];

#[cfg(test)]
mod tests {
    //! packages/protocol/test/dashboard-signin.test.ts, the case about codes. The cases about what
    //! each schema takes are the schemas' own.

    use super::*;
    use crate::DASHBOARD_SIGNIN_CODE_ALPHABET;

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
}
