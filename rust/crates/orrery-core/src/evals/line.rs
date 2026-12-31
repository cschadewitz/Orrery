//! The one line a grade gives as its reason.

use orrery_js::string::is_space;

/// `text` on one line: each run of white space and control characters is one space, and none is at an end.
pub(super) fn one_line(text: &str) -> String {
    let mut line = String::with_capacity(text.len());
    for word in text.split(|char: char| is_space(char) || char.is_control()) {
        if word.is_empty() {
            continue;
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    line
}
