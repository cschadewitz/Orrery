//! Splits a JSON object into its members without reading them, so each keeps its exact text.

/// The members of the object `text`, in order, each with its value's text. Keys are returned as they
/// are written between their quotes.
pub fn members(text: &str) -> Result<Vec<(&str, &str)>, String> {
    let bytes = text.as_bytes();
    let mut at = expect(bytes, space(bytes, 0), b'{')?;
    let mut found = Vec::new();
    at = space(bytes, at);
    if bytes.get(at) == Some(&b'}') {
        return end(bytes, at + 1).map(|()| found);
    }
    loop {
        let key = space(bytes, at);
        let after_key = string(bytes, key)?;
        let value = space(bytes, expect(bytes, space(bytes, after_key), b':')?);
        let after_value = skip(bytes, value)?;
        found.push((&text[key + 1..after_key - 1], &text[value..after_value]));
        at = space(bytes, after_value);
        match bytes.get(at) {
            Some(b',') => at += 1,
            Some(b'}') => return end(bytes, at + 1).map(|()| found),
            _ => return Err(format!("expected ',' or '}}' at byte {at}")),
        }
    }
}

fn space(bytes: &[u8], mut at: usize) -> usize {
    while matches!(bytes.get(at), Some(b' ' | b'\t' | b'\r' | b'\n')) {
        at += 1;
    }
    at
}

fn expect(bytes: &[u8], at: usize, byte: u8) -> Result<usize, String> {
    if bytes.get(at) == Some(&byte) {
        Ok(at + 1)
    } else {
        Err(format!("expected '{}' at byte {at}", byte as char))
    }
}

fn end(bytes: &[u8], at: usize) -> Result<(), String> {
    match space(bytes, at) {
        rest if rest == bytes.len() => Ok(()),
        rest => Err(format!("text after the object, at byte {rest}")),
    }
}

/// The end of the string that starts at `at`.
fn string(bytes: &[u8], at: usize) -> Result<usize, String> {
    let mut i = expect(bytes, at, b'"')?;
    loop {
        match bytes.get(i) {
            Some(b'"') => return Ok(i + 1),
            Some(b'\\') => i += 2,
            Some(_) => i += 1,
            None => return Err(format!("the string at byte {at} does not end")),
        }
    }
}

/// The end of the value that starts at `at`.
fn skip(bytes: &[u8], at: usize) -> Result<usize, String> {
    // What closes each object and array that is open.
    let mut open = Vec::new();
    let mut i = at;
    loop {
        match bytes.get(i) {
            Some(b'"') => i = string(bytes, i)?,
            Some(b @ (b'{' | b'[')) => {
                open.push(if *b == b'{' { b'}' } else { b']' });
                i += 1;
                continue;
            }
            Some(b @ (b'}' | b']')) if open.last() == Some(b) => {
                open.pop();
                i += 1;
            }
            Some(b',' | b':' | b' ' | b'\t' | b'\r' | b'\n') if !open.is_empty() => {
                i += 1;
                continue;
            }
            Some(b'-' | b'0'..=b'9' | b'a'..=b'z') => {
                while matches!(
                    bytes.get(i),
                    Some(b'-' | b'+' | b'.' | b'0'..=b'9' | b'a'..=b'z' | b'E')
                ) {
                    i += 1;
                }
            }
            _ => return Err(format!("expected a value at byte {i}")),
        }
        if open.is_empty() {
            return Ok(i);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::members;

    #[test]
    fn members_keep_their_text() {
        let text = r#"{"case":"a \" }","input":{"x":[1,-2.5e+3,{"y":"]"}],"z":null} , "output" : 7}"#;
        assert_eq!(
            members(text).expect("members"),
            [
                ("case", r#""a \" }""#),
                ("input", r#"{"x":[1,-2.5e+3,{"y":"]"}],"z":null}"#),
                ("output", "7")
            ]
        );
        assert_eq!(members("{}").expect("none"), []);
    }

    #[test]
    fn broken_objects_are_refused() {
        for text in [
            "",
            "[]",
            "{",
            r#"{"a"}"#,
            r#"{"a":}"#,
            r#"{"a":1"#,
            r#"{"a":1}x"#,
            r#"{"a":"x}"#,
            r#"{"a":[1}"#,
        ] {
            assert!(members(text).is_err(), "{text}");
        }
    }
}
