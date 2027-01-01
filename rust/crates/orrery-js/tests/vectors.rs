//! Every function against what Node answered. See rust/vectors/js/generate.mjs.
use orrery_js::json::{self, Value, json};
use orrery_js::regexp::RegExp;
use orrery_js::{buffer, date, number, string, uri};
use std::path::PathBuf;

fn check(name: &str, answer: impl Fn(&Value) -> Value) {
    let directory = std::env::var_os("ORRERY_JS_VECTORS").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../vectors/js"),
        PathBuf::from,
    );
    let text = std::fs::read_to_string(directory.join(format!("{name}.jsonl"))).unwrap();
    let mut wrong = Vec::new();
    let mut total = 0;
    for line in text.lines() {
        total += 1;
        let case = json::parse(line).unwrap();
        let actual = json::stringify(&answer(&case[0]));
        let expected = json::stringify(&case[1]);
        if actual != expected {
            wrong.push(format!(
                "{}\n  expected {expected}\n  actual   {actual}",
                json::stringify(&case[0])
            ));
        }
    }
    assert!(total > 0);
    let shown = wrong.iter().take(12).map(String::as_str).collect::<Vec<_>>().join("\n");
    assert!(wrong.is_empty(), "{name}: {} of {total} differ\n{shown}", wrong.len());
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn position(at: Option<usize>) -> Value {
    at.map_or(json!(-1), |at| json!(at))
}

#[test]
fn json_parse() {
    check("json-parse", |input| match json::parse(text(&input[0])) {
        Ok(value) => json!({ "ok": json::stringify(&value), "pretty": json::stringify_indent(&value, 2) }),
        Err(error) => json!({ "error": error.message }),
    });
}

#[test]
fn number_to_string() {
    check("number-to-string", |input| {
        let value = f64::from_bits(u64::from_str_radix(text(&input[0]), 16).unwrap());
        let digits = input[1].as_u64().unwrap() as usize;
        json!([
            number::to_string(value),
            number::to_fixed(value, digits),
            number::to_string(number::round(value))
        ])
    });
}

#[test]
fn number_from_string() {
    check("number-from-string", |input| {
        let input = text(&input[0]);
        json!(
            [
                number::from_string(input),
                number::parse_float(input),
                number::parse_int(input, 10),
                number::parse_int(input, 16)
            ]
            .map(number::to_string)
        )
    });
}

#[test]
fn string_measure() {
    check("string-measure", |input| {
        let input = text(&input[0]);
        json!([
            string::len(input),
            string::code_point_len(input),
            string::byte_len(input),
            string::is_well_formed(input),
            string::trim(input),
            string::trim_start(input),
            string::trim_end(input),
            string::to_utf8(input),
            input.to_lowercase(),
            input.to_uppercase(),
            string::nfc(input),
            string::nfkd(input),
        ])
    });
}

#[test]
fn string_slice() {
    check("string-slice", |input| {
        let end = input[2].as_i64().map(|end| end as isize);
        json!(string::slice(text(&input[0]), input[1].as_i64().unwrap() as isize, end))
    });
}

#[test]
fn string_find() {
    check("string-find", |input| {
        let (source, part, at) = (text(&input[0]), text(&input[1]), input[2].as_u64().unwrap() as usize);
        json!([
            position(string::index_of(source, part)),
            position(string::last_index_of(source, part)),
            string::char_code_at(source, at),
            string::split(source, part),
            string::pad_start(source, at, part),
            string::pad_end(source, at, part),
        ])
    });
}

#[test]
fn string_compare() {
    check("string-compare", |input| {
        let (a, b) = (text(&input[0]), text(&input[1]));
        let sortable = |text: &str| string::is_well_formed(text) && !text.contains(['\u{ffff}', '\u{e000}']);
        let locale = (sortable(a) && sortable(b)).then(|| string::locale_compare(a, b) as i64);
        json!([string::compare(a, b) as i64, locale])
    });
}

#[test]
fn uris() {
    check("uri", |input| {
        let source = text(&input[0]);
        json!([
            uri::encode_component(source),
            uri::encode_uri(source),
            uri::decode_component(text(&input[1]))
        ])
    });
}

#[test]
fn buffers() {
    check("buffer", |input| {
        let bytes = buffer::from_hex(text(&input[0]));
        json!([
            buffer::to_base64(&bytes),
            buffer::to_base64url(&bytes),
            buffer::to_utf8(&bytes),
            buffer::to_hex(&buffer::from_base64(text(&input[1]))),
            buffer::to_hex(&buffer::from_hex(text(&input[2]))),
        ])
    });
}

#[test]
fn date_parse() {
    check("date-parse", |input| {
        json!(date::parse(text(&input[0])).map(|time| json!([time, date::to_iso_string(time)])))
    });
}

#[test]
fn regexps() {
    check("regexp", |input| {
        let (pattern, flags, source) = (text(&input[0]), text(&input[1]), text(&input[2]));
        let regexp = RegExp::new(pattern, flags).unwrap();
        let found = regexp.exec(source).map(|found| {
            let groups: Vec<Option<&str>> = (0..found.len()).map(|group| found.get(group)).collect();
            json!([found.index, groups, found.name("year")])
        });
        let matches: Vec<usize> = regexp.match_all(source).iter().map(|found| found.index).collect();
        json!([
            found,
            regexp.replace(source, text(&input[3])),
            regexp.split(source),
            matches,
            regexp.to_string()
        ])
    });
}

/// `[index, ...groups]` of each match, or `null` for a pattern that is refused.
fn matches(input: &Value) -> Value {
    let Ok(regexp) = RegExp::new(text(&input[0]), text(&input[1])) else {
        return Value::Null;
    };
    let found = regexp.match_all(text(&input[2])).into_iter().map(|found| {
        let groups = (0..found.len()).map(|group| json!(found.get(group)));
        std::iter::once(json!(found.index)).chain(groups).collect::<Value>()
    });
    found.collect()
}

/// The `i` flag, which never takes `ı` or `ſ` for an ASCII letter, and bounds past what V8 counts to.
#[test]
fn folded() {
    check("folded", matches);
}

/// Repeated groups within repeated groups.
#[test]
fn repeated() {
    check("repeated", matches);
}
