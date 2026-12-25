//! What a `superRefine` body adds its issues to, and `orrery-js` under short names, until SCHEMA's
//! generated runtime lands.

pub use orrery_js::date::parse as date_parse;
use orrery_js::regexp::RegExp;
pub use orrery_js::string::{is_space, len, trim};

/// `new RegExp(pattern).test(text)`, or `None` when the pattern is not a regular expression.
pub fn regexp_test(pattern: &str, text: &str) -> Option<bool> {
    Some(RegExp::new(pattern, "").ok()?.test(text))
}

/// The issues a `superRefine` body adds.
#[derive(Debug, Default)]
pub struct RefineCtx {
    pub issues: Vec<(Vec<String>, String)>,
}

impl RefineCtx {
    pub fn add_issue(&mut self, path: &[&str], message: impl Into<String>) {
        self.issues
            .push((path.iter().map(|p| (*p).to_owned()).collect(), message.into()));
    }
}
