//! Safe dotted-path lookup used by templates and expressions: `a.b[0].c`.

use serde_json::Value;

/// The value at `path` in `root`, or `None` when nothing is there.
pub fn path_get<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    if path.is_empty() || path == "." {
        return Some(root);
    }
    let mut cur = root;
    for part in dotted(path).split('.').filter(|p| !p.is_empty()) {
        if matches!(part, "__proto__" | "constructor" | "prototype") {
            return None;
        }
        cur = match cur {
            Value::Object(entries) => entries.get(part)?,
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
    Some(cur)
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
