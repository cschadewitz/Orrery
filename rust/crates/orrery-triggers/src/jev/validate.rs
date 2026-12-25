//! Validation of a System One response against the questions that were asked. The model's output is
//! data that drives routing, so every field is checked before anything downstream reads it: the
//! answer ids must be exactly the question ids, each answer must be of the asked type, a choice must
//! be one of the offered options, and every probability, score and confidence must be a finite number
//! inside its range. A response that fails any of these is rejected whole: there is no partial credit
//! and nothing is inferred to fill a gap.

use indexmap::IndexMap;
use orrery_base::Json;
use orrery_core::expr::JsValue;
use orrery_js::{number, string};

use super::{JevAnswer, JevQuestion, JevResponse, JevUsage};

/// Probabilities are reported rounded; this is how far from 1 a distribution may sum.
const SUM_TOLERANCE: f64 = 0.02;

fn unit(value: Option<&Json>) -> Option<f64> {
    value.and_then(Json::as_f64).filter(|v| (0.0..=1.0).contains(v))
}

/// `String(value)`, where `None` is `undefined`.
fn text(value: Option<&Json>) -> String {
    value
        .map_or(JsValue::Undefined, JsValue::from)
        .to_js_string()
        .to_string()
}

/// A distribution over exactly `keys`, every entry in [0, 1], summing to 1 within tolerance.
fn distribution(
    raw: Option<&Json>,
    keys: &[String],
    at: &str,
    problems: &mut Vec<String>,
) -> Option<IndexMap<String, f64>> {
    let Some(raw) = raw.and_then(Json::as_object) else {
        problems.push(format!("{at}: probabilities must be an object"));
        return None;
    };
    let mut got: Vec<&str> = raw.keys().map(String::as_str).collect();
    let mut want: Vec<&str> = keys.iter().map(String::as_str).collect();
    got.sort_by(|a, b| string::compare(a, b));
    want.sort_by(|a, b| string::compare(a, b));
    if got != want {
        problems.push(format!(
            "{at}: probabilities cover [{}], expected [{}]",
            got.join(", "),
            want.join(", ")
        ));
        return None;
    }
    let mut out = IndexMap::new();
    let mut sum = 0.0;
    for key in keys {
        let Some(probability) = unit(raw.get(key)) else {
            problems.push(format!("{at}: probability for '{key}' is not a number in [0, 1]"));
            return None;
        };
        out.insert(key.clone(), probability);
        sum += probability;
    }
    if f64::abs(sum - 1.0) > SUM_TOLERANCE {
        problems.push(format!(
            "{at}: probabilities sum to {}, expected 1",
            number::to_fixed(sum, 3)
        ));
        return None;
    }
    Some(out)
}

fn confidence(raw: Option<&Json>, at: &str, problems: &mut Vec<String>) -> Option<f64> {
    let value = unit(raw);
    if value.is_none() {
        problems.push(format!("{at}: confidence is not a number in [0, 1]"));
    }
    value
}

fn answer(id: &str, question: &JevQuestion, raw: &Json, problems: &mut Vec<String>) -> Option<JevAnswer> {
    let at = format!("answers.{id}");
    let Some(raw) = raw.as_object() else {
        problems.push(format!("{at}: must be an object"));
        return None;
    };
    if let Some(given) = raw.get("type")
        && given.as_str() != Some(question.r#type())
    {
        problems.push(format!(
            "{at}: type is '{}', asked for '{}'",
            given.as_str().unwrap_or("[invalid]"),
            question.r#type()
        ));
        return None;
    }
    match question {
        JevQuestion::Noul(_) => {
            let noul = unit(raw.get("noul"));
            if noul.is_none() {
                problems.push(format!("{at}: noul is not a number in [0, 1]"));
            }
            Some(JevAnswer::Noul { noul: noul? })
        }
        JevQuestion::Choice(question) => {
            let options: Vec<String> = question.criteria.keys().cloned().collect();
            let given = raw.get("choice");
            let Some(choice) = given
                .and_then(Json::as_str)
                .filter(|c| question.criteria.contains_key(*c))
            else {
                problems.push(format!(
                    "{at}: choice '{}' is not one of [{}]",
                    text(given),
                    options.join(", ")
                ));
                return None;
            };
            let probabilities = distribution(raw.get("probabilities"), &options, &at, problems);
            let confidence = confidence(raw.get("confidence"), &at, problems);
            Some(JevAnswer::Choice {
                choice: choice.to_owned(),
                probabilities: probabilities?,
                confidence: confidence?,
            })
        }
        JevQuestion::Score(question) => {
            let levels = question.criteria.len();
            let top = levels.saturating_sub(1) as f64;
            let given = raw.get("score");
            let Some(score) = given.and_then(Json::as_f64).filter(|s| (0.0..=top).contains(s)) else {
                problems.push(format!("{at}: score '{}' is not a number in [0, {top}]", text(given)));
                return None;
            };
            let keys: Vec<String> = (0..levels).map(|level| level.to_string()).collect();
            let probabilities = distribution(raw.get("probabilities"), &keys, &at, problems);
            let confidence = confidence(raw.get("confidence"), &at, problems);
            let legend = raw.get("legend").and_then(Json::as_object);
            Some(JevAnswer::Score {
                score,
                probabilities: probabilities?,
                confidence: confidence?,
                levels,
                normalized: if top == 0.0 { 0.0 } else { score / top },
                legend: legend.map(|legend| legend.iter().map(|(k, v)| (k.clone(), text(Some(v)))).collect()),
            })
        }
    }
}

/// Check a raw response body against `questions`. Every problem is reported, not just the first.
pub fn validate_jev_response(
    questions: &IndexMap<String, JevQuestion>,
    raw: &Json,
) -> std::result::Result<JevResponse, Vec<String>> {
    let Some(raw) = raw.as_object() else {
        return Err(vec!["response is not an object".to_owned()]);
    };
    let Some(returned) = raw.get("answers").and_then(Json::as_object) else {
        return Err(vec!["response has no 'answers' object".to_owned()]);
    };

    let mut problems = Vec::new();
    for id in questions.keys().filter(|id| !returned.contains_key(*id)) {
        problems.push(format!("answers.{id}: missing"));
    }
    for id in returned.keys().filter(|id| !questions.contains_key(*id)) {
        problems.push(format!("answers.{id}: not a question that was asked"));
    }

    let mut answers = IndexMap::new();
    for (id, question) in questions {
        // The TypeScript takes a question named as a member of `Object.prototype` for answered. Not here.
        if let Some(given) = returned.get(id)
            && let Some(answer) = answer(id, question, given, &mut problems)
        {
            answers.insert(id.clone(), answer);
        }
    }

    let model = raw.get("model").and_then(Json::as_str).map(str::to_owned);
    if raw.contains_key("model") && model.is_none() {
        problems.push("model is not a string".to_owned());
    }

    let usage = raw.get("usage").and_then(|usage| {
        let count = |name: &str| usage.get(name).and_then(Json::as_f64).filter(|count| *count >= 0.0);
        let read = count("input_tokens").zip(count("output_tokens"));
        if read.is_none() {
            problems.push("usage is malformed".to_owned());
        }
        read.map(|(input_tokens, output_tokens)| JevUsage {
            input_tokens,
            output_tokens,
        })
    });

    if problems.is_empty() {
        Ok(JevResponse { model, answers, usage })
    } else {
        Err(problems)
    }
}

#[cfg(test)]
mod tests;
