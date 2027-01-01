//! Safe dotted-path lookup used by templates and expressions: `a.b[0].c`.

use std::borrow::Cow;

use serde_json::Value;

/// The value at `path` in `root`, or `None` when nothing is there.
pub fn path_get<'a>(root: &'a Value, path: &str) -> Option<Cow<'a, Value>> {
    if path.is_empty() || path == "." {
        return Some(Cow::Borrowed(root));
    }
    let mut cur = root;
    let path = dotted(path);
    let mut parts = path.split('.').filter(|p| !p.is_empty());
    while let Some(part) = parts.next() {
        if matches!(part, "__proto__" | "constructor" | "prototype") {
            return None;
        }
        cur = match cur {
            Value::Object(entries) => entries.get(part)?,
            // A length is a number, which has nothing below it.
            Value::Array(items) if part == "length" => {
                return parts.next().is_none().then(|| Cow::Owned(items.len().into()));
            }
            // Only the canonical spelling is an index: `a[01]` names nothing.
            Value::Array(items) => {
                let index: usize = part.parse().ok()?;
                if index.to_string() != part {
                    return None;
                }
                items.get(index)?
            }
            _ => return None,
        };
    }
    Some(Cow::Borrowed(cur))
}

/// One field of an artifact's data, as decisions, deliverable checks and eval graders read it: an
/// exact top-level key wins when both it and a nested path exist.
pub fn artifact_field_get<'a>(data: &'a Value, field: &str) -> Option<Cow<'a, Value>> {
    data.get(field).map(Cow::Borrowed).or_else(|| path_get(data, field))
}

/// `path` with every `[12]` written as `.12`.
fn dotted(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut rest = path;
    while let Some(open) = rest.find('[') {
        let (before, bracket) = rest.split_at(open);
        out.push_str(before);
        let digits = &bracket[1..];
        let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
        if end > 0 && digits[end..].starts_with(']') {
            out.push('.');
            out.push_str(&digits[..end]);
            rest = &digits[end + 1..];
        } else {
            out.push('[');
            rest = digits;
        }
    }
    out.push_str(rest);
    out
}
