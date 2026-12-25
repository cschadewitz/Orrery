//! The string formats that only [`from_json_schema`](crate::from_json_schema) uses, from Zod's `core/regexes.ts`
//! and `core/schemas.ts`.

use orrery_js::json::{self, Value};
use orrery_js::regexp::RegExp;
use orrery_js::{number, regexp, string};

use crate::graph::{Format, Rule};

/// The check that `format: name` in JSON Schema stands for. Zod takes no notice of a name it does not know.
pub(crate) fn of_json_schema(name: &str) -> Option<Rule> {
    let pattern = |format: &str, regexp: &RegExp| Rule::Pattern {
        format: format.to_owned(),
        regexp: regexp.clone(),
    };
    Some(match name {
        "email" => pattern(
            "email",
            regexp!(
                r"^(?:[A-Za-z0-9_'+\-]+\.)*[A-Za-z0-9_'+\-]*[A-Za-z0-9_+-]@(?:[A-Za-z0-9][A-Za-z0-9\-]*\.)+[A-Za-z]{2,}$"
            ),
        ),
        "uri" | "uri-reference" => Rule::Url { protocol: None },
        "uuid" | "guid" => pattern(
            "uuid",
            regexp!(
                r"^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
            ),
        ),
        "date-time" => pattern(
            "datetime",
            regexp!(
                r"^(?:(?:\d\d[2468][048]|\d\d[13579][26]|\d\d0[48]|[02468][048]00|[13579][26]00)-02-29|\d{4}-(?:(?:0[13578]|1[02])-(?:0[1-9]|[12]\d|3[01])|(?:0[469]|11)-(?:0[1-9]|[12]\d|30)|(?:02)-(?:0[1-9]|1\d|2[0-8])))T(?:(?:[01]\d|2[0-3]):[0-5]\d:[0-5]\d(?:\.\d+)?(?:Z|([+-](?:[01]\d|2[0-3]):[0-5]\d)))$"
            ),
        ),
        "date" => pattern(
            "date",
            regexp!(
                r"^(?:(?:\d\d[2468][048]|\d\d[13579][26]|\d\d0[48]|[02468][048]00|[13579][26]00)-02-29|\d{4}-(?:(?:0[13578]|1[02])-(?:0[1-9]|[12]\d|3[01])|(?:0[469]|11)-(?:0[1-9]|[12]\d|30)|(?:02)-(?:0[1-9]|1\d|2[0-8])))$"
            ),
        ),
        "time" => pattern(
            "regex",
            regexp!(r"^(?:[01]\d|2[0-3]):[0-5]\d:[0-5]\d(?:\.\d+)?(?:Z|[+-](?:[01]\d|2[0-3]):[0-5]\d)$"),
        ),
        "duration" => pattern(
            "duration",
            regexp!(r"^P(?:(\d+W)|(?!.*W)(?=\d|T\d)(\d+Y)?(\d+M)?(\d+D)?(T(?=\d)(\d+H)?(\d+M)?(\d+([.,]\d+)?S)?)?)$"),
        ),
        "hostname" => Rule::Format(Format::Hostname),
        "ipv4" => pattern(
            "ipv4",
            regexp!(
                r"^(?:(?:25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9][0-9]|[0-9])\.){3}(?:25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9][0-9]|[0-9])$"
            ),
        ),
        "ipv6" => Rule::Format(Format::IpV6),
        "mac" => pattern(
            "mac",
            regexp!(r"^(?:[0-9A-F]{2}:){5}[0-9A-F]{2}$|^(?:[0-9a-f]{2}:){5}[0-9a-f]{2}$"),
        ),
        "cidr" => pattern(
            "cidrv4",
            regexp!(
                r"^((25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9][0-9]|[0-9])\.){3}(25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9][0-9]|[0-9])\/([0-9]|[1-2][0-9]|3[0-2])$"
            ),
        ),
        "cidr-v6" => Rule::Format(Format::CidrV6),
        "base64" => Rule::Format(Format::Base64),
        "base64url" => Rule::Format(Format::Base64Url),
        "e164" => pattern("e164", regexp!(r"^\+[1-9]\d{6,14}$")),
        "credit_card" => Rule::Format(Format::CreditCard),
        "iban" => Rule::Format(Format::Iban),
        "jwt" => Rule::Format(Format::Jwt),
        "emoji" => pattern(
            "emoji",
            regexp!(
                r"^(?=[\s\S]*[\p{Extended_Pictographic}\p{Regional_Indicator}\u20E3])[\p{Extended_Pictographic}\p{Emoji_Component}]+$",
                "u"
            ),
        ),
        "nanoid" => pattern("nanoid", regexp!(r"^[a-zA-Z0-9_-]{21}$")),
        "cuid" => pattern("cuid", regexp!(r"^[cC][0-9a-z]{6,}$")),
        "cuid2" => pattern("cuid2", regexp!(r"^[0-9a-z]+$")),
        "ulid" => pattern("ulid", regexp!(r"^[0-7][0-9A-HJKMNP-TV-Za-hjkmnp-tv-z]{25}$")),
        "xid" => pattern("xid", regexp!(r"^[0-9a-vA-V]{20}$")),
        "ksuid" => pattern("ksuid", regexp!(r"^[A-Za-z0-9]{27}$")),
        _ => return None,
    })
}

/// The format's name if a text is not in it.
pub(crate) fn refused(format: Format, text: &str) -> Option<&'static str> {
    let (name, fits): (_, fn(&str) -> bool) = match format {
        Format::Base64 => ("base64", |text| from_base64(text).is_some()),
        Format::Base64Url => ("base64url", |text| {
            let alphabet = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_');
            let padded = string::pad_end(text, text.len().div_ceil(4) * 4, "=");
            text.bytes().all(alphabet) && from_base64(&padded.replace('-', "+").replace('_', "/")).is_some()
        }),
        Format::CreditCard => ("credit_card", is_credit_card),
        Format::CidrV6 => ("cidrv6", is_cidr_v6),
        Format::Hostname => ("hostname", |text| {
            regexp!(r"^(?=.{1,253}\.?$)[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?(?:\.[a-zA-Z0-9](?:[-0-9a-zA-Z]{0,61}[0-9a-zA-Z])?)*\.?$").test(text)
        }),
        Format::Iban => ("iban", is_iban),
        Format::IpV6 => ("ipv6", is_ipv6),
        Format::Jwt => ("jwt", |text| is_jwt(text).is_some()),
    };
    (!fits(text)).then_some(name)
}

fn is_ipv6(text: &str) -> bool {
    let alphabet = |byte: u8| byte.is_ascii_hexdigit() || matches!(byte, b':' | b'.');
    !text.is_empty() && text.bytes().all(alphabet) && url::Url::parse(&format!("http://[{text}]")).is_ok()
}

fn is_cidr_v6(text: &str) -> bool {
    let Some((address, prefix)) = text.split_once('/') else {
        return false;
    };
    let size = number::from_string(prefix);
    !prefix.is_empty() && number::to_string(size) == prefix && (0.0..=128.0).contains(&size) && is_ipv6(address)
}

/// What `atob` makes of a text without space whose length is a multiple of four.
fn from_base64(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(4) || !text.is_ascii() {
        return None;
    }
    decode(text)
}

/// `atob` of a text without space in it. The bits that are left over do not matter to it.
fn decode(text: &str) -> Option<Vec<u8>> {
    let whole = text.len().is_multiple_of(4);
    let body = match text.strip_suffix("==").or_else(|| text.strip_suffix('=')) {
        Some(body) if whole => body,
        Some(_) => return None,
        None => text,
    };
    if body.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(body.len() / 4 * 3 + 2);
    let (mut bits, mut size) = (0_u32, 0);
    for byte in body.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(value);
        size += 6;
        if size >= 8 {
            size -= 8;
            out.push((bits >> size) as u8);
        }
    }
    Some(out)
}

/// The shape, and the sum that its last digit makes right.
fn is_credit_card(text: &str) -> bool {
    if !regexp!(r"^\d(?:[ -]?\d){11,18}$").test(text) {
        return false;
    }
    let digits = text
        .bytes()
        .rev()
        .filter(u8::is_ascii_digit)
        .map(|byte| u32::from(byte - b'0'));
    let sum: u32 = digits
        .enumerate()
        .map(|(at, digit)| match (at % 2, digit * 2) {
            (0, _) => digit,
            (_, twice @ 10..) => twice - 9,
            (_, twice) => twice,
        })
        .sum();
    sum.is_multiple_of(10)
}

/// The shape, and ISO 7064's sum over the text with its first four characters last.
fn is_iban(text: &str) -> bool {
    if !regexp!(r"^[A-Z]{2}(?!00|01|99)\d{2}[A-Z0-9]{11,30}$").test(text) {
        return false;
    }
    let (first, others) = text.split_at(4);
    let rest = others.bytes().chain(first.bytes()).fold(0, |rest, byte| {
        let digit = match byte {
            b'A'..=b'Z' => return (rest * 100 + u32::from(byte - b'A') + 10) % 97,
            _ => u32::from(byte - b'0'),
        };
        (rest * 10 + digit) % 97
    });
    rest == 1
}

/// Whether the first of three parts is the header of a token. `None` if it is not.
fn is_jwt(text: &str) -> Option<()> {
    let parts: Vec<_> = text.split('.').collect();
    let [header, _, _] = parts.as_slice() else { return None };
    let spaces = ['\t', '\n', '\u{c}', '\r', ' '];
    let bytes = decode(&header.replace(spaces, "")).filter(|bytes| !bytes.is_empty())?;
    // `atob` gives one character for each byte.
    let header = json::parse(&bytes.into_iter().map(char::from).collect::<String>()).ok()?;
    if matches!(header, Value::Array(_)) {
        return None;
    }
    let header = header.as_object()?;
    if header.get("typ").is_some_and(|typ| typ != "JWT") {
        return None;
    }
    header.get("alg").filter(|alg| is_truthy(alg)).map(|_| ())
}

pub(crate) fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(on) => *on,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}
