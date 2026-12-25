//! packages/protocol/src/dashboard.ts, dashboard-sessions.ts and dashboard-signin.ts.

use orrery_js::{regexp, string};

pub const DASHBOARD_READS_PER_MINUTE: i64 = 120;
pub const DASHBOARD_RATE_WINDOW_MS: i64 = 60_000;
pub const DASHBOARD_MAX_SESSIONS: i64 = 1024;

pub const DASHBOARD_SIGNIN_CODE_ALPHABET: &str = "23456789ABCDEFGHJKMNPQRSTUVWXYZ";
pub const DASHBOARD_SIGNIN_CODE_LENGTH: usize = 8;
pub const DASHBOARD_SIGNIN_TTL_MS: i64 = 5 * 60_000;
pub const DASHBOARD_SIGNIN_MAX_WAITING: i64 = 5;
pub const DASHBOARD_SIGNIN_MAX_WRONG_ANSWERS: i64 = 3;
pub const DASHBOARD_SIGNIN_STARTS_PER_ADDRESS: i64 = 3;
pub const DASHBOARD_SIGNIN_STARTS_PER_DAEMON: i64 = 12;
pub const DASHBOARD_SIGNIN_POLL_MS: i64 = 2_000;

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
