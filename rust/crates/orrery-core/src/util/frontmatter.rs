//! Markdown front matter helpers.
//!
//! Artifacts in the AI-SDLC (intent.md, spec.md, plan.md, ...) are markdown files whose YAML front
//! matter carries the machine-readable part: status, verdicts, decomposition items, links to parent
//! artifacts. Orrery reads that front matter to drive decisions and loops without having to parse
//! prose.

use orrery_base::{JsonObject, OrreryError};
use orrery_js::json::Exotic;
use orrery_js::string::trim_start;
use serde_json::Value;

use super::yaml;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FrontMatterDocument {
    pub data: JsonObject,
    pub body: String,
}

/// `text` split at its front matter: the YAML between the first line `---` and the next line that
/// starts with `---`, and what follows.
fn split(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix("---")?;
    let rest = rest.strip_prefix("\r\n").or_else(|| rest.strip_prefix('\n'))?;
    let close = rest.find("\n---")?;
    let yaml = &rest[..close];
    let yaml = yaml.strip_suffix('\r').unwrap_or(yaml);
    let after = &rest[close + "\n---".len()..];
    let after = after.strip_prefix('\r').unwrap_or(after);
    Some((yaml, after.strip_prefix('\n').unwrap_or(after)))
}

/// The front matter and body of `text`. Text without front matter is all body. Fails only when the
/// front matter is not YAML.
pub fn parse_front_matter(text: &str) -> Result<FrontMatterDocument, OrreryError> {
    let Some((yaml, body)) = split(text) else {
        return Ok(FrontMatterDocument {
            data: JsonObject::new(),
            body: text.to_owned(),
        });
    };
    let value = yaml::parse(yaml)?;
    // A date or a set is an object without fields.
    let plain = Exotic::of(&value).is_none();
    let data = match value {
        Value::Object(data) if plain => data,
        _ => JsonObject::new(),
    };
    Ok(FrontMatterDocument {
        data,
        body: body.to_owned(),
    })
}

pub fn serialize_front_matter(data: &JsonObject, body: &str) -> String {
    if data.is_empty() {
        return body.to_owned();
    }
    format!("---\n{}\n---\n{body}", yaml::stringify(&Value::Object(data.clone())))
}

/// Try JSON first (for `.json` artifacts), then front matter.
pub fn extract_structured_data(text: &str, media_type: Option<&str>) -> Result<JsonObject, OrreryError> {
    if (media_type == Some("application/json") || trim_start(text).starts_with('{'))
        && let Ok(Value::Object(data)) = orrery_js::json::parse(text)
    {
        return Ok(data);
    }
    Ok(parse_front_matter(text)?.data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    fn parts(text: &str) -> (Value, String) {
        let doc = parse_front_matter(text).unwrap();
        (Value::Object(doc.data), doc.body)
    }

    #[test]
    fn splits_at_the_first_closing_line() {
        assert_eq!(
            parts("---\na: 1\n---\nbody\n---\nmore"),
            (json!({ "a": 1 }), "body\n---\nmore".into())
        );
        assert_eq!(parts("---\r\na: 1\r\n---\r\nbody"), (json!({ "a": 1 }), "body".into()));
        // The closing line may carry more text; it is then part of the body.
        assert_eq!(parts("---\na: 1\n---- x"), (json!({ "a": 1 }), "- x".into()));
        assert_eq!(parts("---\na: 1\n---"), (json!({ "a": 1 }), "".into()));
    }

    #[test]
    fn text_without_front_matter_is_body() {
        for text in ["", "plain", "---", "---\n---\n", " ---\na: 1\n---\n", "---\na: 1\n"] {
            assert_eq!(parts(text), (json!({}), text.into()), "{text:?}");
        }
        assert_eq!(parts("---\n\n---\nx"), (json!({}), "x".into()));
        assert_eq!(parts("---\n- 1\n---\nx"), (json!({}), "x".into()));
    }

    #[test]
    fn reads_json_before_front_matter() {
        let data = |text: &str, media: Option<&str>| Value::Object(extract_structured_data(text, media).unwrap());
        assert_eq!(data(" {\"a\": 1}", None), json!({ "a": 1 }));
        assert_eq!(data("[1]", Some("application/json")), json!({}));
        assert_eq!(data("---\na: 2\n---\n", Some("application/json")), json!({ "a": 2 }));
    }
}
