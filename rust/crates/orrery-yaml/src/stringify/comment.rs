//! `stringify/stringifyComment.js`

use crate::js::is_line_terminator;

/// Each line, and the line break that ends it. JavaScript's `^` and `$` see more line breaks than `\n`.
fn lines(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.split_inclusive(is_line_terminator).map(|line| {
        let end = line.trim_end_matches(is_line_terminator).len();
        line.split_at(end)
    })
}

/// Empty comment lines are left empty,
/// lines consisting of a single space are replaced by `#`,
/// and all other lines are prefixed with a `#`.
pub(super) fn stringify_comment(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for (line, end) in lines(text) {
        if !line.is_empty() {
            out.push('#');
        }
        if line != " " {
            out.push_str(line);
        }
        out.push_str(end);
    }
    out
}

pub(super) fn indent_comment(comment: &str, indent: &str) -> String {
    if !comment.is_empty() && comment.bytes().all(|b| b == b'\n') {
        return comment[1..].to_owned();
    }
    if indent.is_empty() {
        return comment.to_owned();
    }
    let mut out = String::with_capacity(comment.len() + indent.len());
    for (line, end) in lines(comment) {
        if line.bytes().any(|b| b != b' ') {
            out.push_str(indent);
        }
        out.push_str(line);
        out.push_str(end);
    }
    out
}

/// A comment after `text`: on the same line when it has one line.
pub(super) fn line_comment(text: &str, indent: &str, comment: &str) -> String {
    if text.ends_with('\n') {
        indent_comment(comment, indent)
    } else if comment.contains('\n') {
        format!("\n{}", indent_comment(comment, indent))
    } else if text.ends_with(' ') {
        comment.to_owned()
    } else {
        format!(" {comment}")
    }
}
