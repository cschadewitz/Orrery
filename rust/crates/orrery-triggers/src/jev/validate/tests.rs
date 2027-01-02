//! packages/integrations/test/jev-eval.test.ts, "validateJevResponse".

use super::*;
use orrery_base::json;
use pretty_assertions::assert_eq;

fn questions() -> IndexMap<String, JevQuestion> {
    let questions = json!({
        "pick": { "type": "choice", "instructions": "?", "criteria": { "a": "A", "b": "B" } },
        "rate": { "type": "score", "instructions": "?", "criteria": ["low", "mid", "high"] },
        "yes": { "type": "noul", "instructions": "?" },
    });
    orrery_js::json::from_value(questions).unwrap()
}

fn good() -> Json {
    json!({
        "model": "jev-1.13.0",
        "answers": {
            "pick": { "type": "choice", "choice": "a", "probabilities": { "a": 0.7, "b": 0.3 }, "confidence": 0.4 },
            "rate": { "type": "score", "score": 2, "probabilities": { "0": 0, "1": 0, "2": 1 }, "confidence": 1 },
            "yes": { "type": "noul", "noul": 0.5 },
        },
        "usage": { "input_tokens": 10, "output_tokens": 1 },
    })
}

fn with_answer(id: &str, patch: Json) -> Json {
    let mut raw = good();
    for (name, value) in patch.as_object().unwrap() {
        raw["answers"][id][name] = value.clone();
    }
    raw
}

fn with(name: &str, value: Json) -> Json {
    let mut raw = good();
    raw[name] = value;
    raw
}

fn problems_of(raw: &Json) -> Vec<String> {
    validate_jev_response(&questions(), raw, &str::to_owned)
        .err()
        .unwrap_or_default()
}

#[test]
fn accepts_a_well_formed_response_and_derives_the_scores_normalized_position() {
    let response = validate_jev_response(&questions(), &good(), &str::to_owned).unwrap();
    assert_eq!(response.model.as_deref(), Some("jev-1.13.0"));
    assert_eq!(
        response.usage,
        Some(JevUsage {
            input_tokens: 10.0,
            output_tokens: 1.0
        })
    );
    let rate = orrery_js::json::to_value(&response.answers["rate"]);
    assert_eq!(
        rate,
        json!({
            "type": "score", "score": 2, "probabilities": { "0": 0, "1": 0, "2": 1 }, "confidence": 1,
            "levels": 3, "normalized": 1,
        })
    );
}

#[test]
fn keeps_a_legend_with_every_label_as_text() {
    let raw = with_answer(
        "rate",
        json!({ "legend": { "0": "low", "1": 1.5, "2": null, "3": ["a", null] } }),
    );
    let response = validate_jev_response(&questions(), &raw, &str::to_owned).unwrap();
    let JevAnswer::Score { legend, .. } = &response.answers["rate"] else {
        panic!("not a score");
    };
    let legend = orrery_js::json::to_value(legend);
    assert_eq!(legend, json!({ "0": "low", "1": "1.5", "2": "null", "3": "a," }));
}

#[test]
fn tolerates_a_distribution_that_rounds_to_1_but_not_one_that_does_not() {
    let close = with_answer("pick", json!({ "probabilities": { "a": 0.69, "b": 0.3 } }));
    assert_eq!(problems_of(&close), Vec::<String>::new());
    let far = with_answer("pick", json!({ "probabilities": { "a": 0.5, "b": 0.3 } }));
    assert_eq!(
        problems_of(&far),
        ["answers.pick: probabilities sum to 0.800, expected 1"]
    );
}

#[test]
fn rejects_a_choice_that_is_not_what_was_asked() {
    let cases = [
        (
            json!({ "choice": "c" }),
            "answers.pick: choice 'c' is not one of [a, b]",
        ),
        (
            json!({ "choice": null }),
            "answers.pick: choice 'null' is not one of [a, b]",
        ),
        (
            json!({ "probabilities": { "a": 1, "c": 0 } }),
            "answers.pick: probabilities cover [a, c], expected [a, b]",
        ),
        (
            json!({ "probabilities": { "a": 1.2, "b": -0.2 } }),
            "answers.pick: probability for 'a' is not a number in [0, 1]",
        ),
        (
            json!({ "probabilities": [1, 0] }),
            "answers.pick: probabilities must be an object",
        ),
        (
            json!({ "confidence": 1.5 }),
            "answers.pick: confidence is not a number in [0, 1]",
        ),
        (
            json!({ "type": "noul" }),
            "answers.pick: type is 'noul', asked for 'choice'",
        ),
        (
            json!({ "type": 4 }),
            "answers.pick: type is '[invalid]', asked for 'choice'",
        ),
    ];
    for (patch, problem) in cases {
        assert_eq!(problems_of(&with_answer("pick", patch)), [problem]);
    }
}

#[test]
fn rejects_a_score_that_is_not_on_the_rubric() {
    let cases = [
        (
            json!({ "score": 2.5 }),
            "answers.rate: score '2.5' is not a number in [0, 2]",
        ),
        (
            json!({ "score": -1 }),
            "answers.rate: score '-1' is not a number in [0, 2]",
        ),
        (
            json!({ "score": "high" }),
            "answers.rate: score 'high' is not a number in [0, 2]",
        ),
        (
            json!({ "probabilities": { "0": 1, "1": 0 } }),
            "answers.rate: probabilities cover [0, 1], expected [0, 1, 2]",
        ),
    ];
    for (patch, problem) in cases {
        assert_eq!(problems_of(&with_answer("rate", patch)), [problem]);
    }
    let mut raw = good();
    raw["answers"]["rate"]
        .as_object_mut()
        .unwrap()
        .shift_remove("confidence");
    assert_eq!(
        problems_of(&raw),
        ["answers.rate: confidence is not a number in [0, 1]"]
    );
}

#[test]
fn rejects_a_noul_outside_its_range_or_of_the_wrong_type() {
    let wrong = "answers.yes: noul is not a number in [0, 1]";
    assert_eq!(problems_of(&with_answer("yes", json!({ "noul": 1.01 }))), [wrong]);
    assert_eq!(problems_of(&with_answer("yes", json!({ "noul": "0.5" }))), [wrong]);
    let mut raw = good();
    raw["answers"]["yes"] = json!("yes");
    assert_eq!(problems_of(&raw), ["answers.yes: must be an object"]);
}

#[test]
fn rejects_a_response_of_another_shape() {
    assert_eq!(problems_of(&Json::Null), ["response is not an object"]);
    assert_eq!(problems_of(&json!("ok")), ["response is not an object"]);
    assert_eq!(
        problems_of(&json!({ "model": "x" })),
        ["response has no 'answers' object"]
    );
    assert_eq!(
        problems_of(&with("usage", json!({ "input_tokens": "10" }))),
        ["usage is malformed"]
    );
    assert_eq!(problems_of(&with("usage", Json::Null)), ["usage is malformed"]);
    assert_eq!(problems_of(&with("model", json!(13))), ["model is not a string"]);
    let bare = json!({ "answers": good()["answers"] });
    let response = validate_jev_response(&questions(), &bare, &str::to_owned).unwrap();
    assert_eq!((response.model, response.usage), (None, None));
}

#[test]
fn reports_every_problem_not_just_the_first() {
    let raw = json!({ "answers": { "pick": { "choice": "z" }, "extra": {} } });
    assert_eq!(
        problems_of(&raw),
        [
            "answers.rate: missing",
            "answers.yes: missing",
            "answers.extra: not a question that was asked",
            "answers.pick: choice 'z' is not one of [a, b]",
        ]
    );
}

#[test]
fn keeps_the_names_of_a_legends_levels_whatever_the_key_is_and_every_other_name_without_it() {
    let legend = json!({ "0": "0 of 10", "2": "all", "3": 10, "10": "none", "a": ["b", 0] });
    let raw = with_answer("rate", json!({ "legend": legend }));
    let response = validate_jev_response(&questions(), &raw, &|text| text.replace('0', "*")).unwrap();
    let rate = orrery_js::json::to_value(&response.answers["rate"]);
    assert_eq!(rate["probabilities"], json!({ "0": 0, "1": 0, "2": 1 }));
    assert_eq!(
        rate["legend"],
        json!({ "0": "* of 1*", "2": "all", "3": "1*", "a": "b,*" })
    );
}

/// With the very words that a key is replaced with among the ids. A workflow cannot use such an id, but what
/// is checked is what the provider said, never what is left of it.
#[test]
fn does_not_take_the_key_for_an_id_that_looks_like_it_without_the_key() {
    const KEY: &str = "fixture-token";
    let hidden: IndexMap<String, JevQuestion> = orrery_js::json::from_value(json!({
        "[REDACTED]": {
            "type": "choice",
            "instructions": "?",
            "criteria": { "[REDACTED]": "Hidden", "plain": "Seen" },
        },
    }))
    .unwrap();
    let own = json!({
        "type": "choice",
        "choice": "[REDACTED]",
        "probabilities": { "[REDACTED]": 1, "plain": 0 },
        "confidence": 1,
    });
    let own_with = |name: &str, value: Json| {
        let mut answer = own.clone();
        answer[name] = value;
        answer
    };
    let answered = |answers: Json| {
        let quoted = |text: &str| text.replace(KEY, "[REDACTED]");
        validate_jev_response(&hidden, &json!({ "answers": answers }), &quoted)
    };
    assert!(answered(json!({ "[REDACTED]": own })).is_ok());
    let cases = [
        (
            json!({ "[REDACTED]": own_with("choice", KEY.into()) }),
            vec!["answers.[REDACTED]: choice '[REDACTED]' is not one of [[REDACTED], plain]"],
        ),
        (
            json!({ "[REDACTED]": own_with("probabilities", json!({ KEY: 1, "plain": 0 })) }),
            vec!["answers.[REDACTED]: probabilities cover [[REDACTED], plain], expected [[REDACTED], plain]"],
        ),
        (
            json!({ KEY: own }),
            vec![
                "answers.[REDACTED]: missing",
                "answers.[REDACTED]: not a question that was asked",
            ],
        ),
        (
            json!({ "[REDACTED]": own, KEY: own_with("choice", "plain".into()) }),
            vec!["answers.[REDACTED]: not a question that was asked"],
        ),
    ];
    for (answers, problems) in cases {
        assert_eq!(answered(answers).unwrap_err(), problems);
    }
}
