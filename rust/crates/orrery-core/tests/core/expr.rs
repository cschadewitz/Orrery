//! packages/core/test/expr.test.ts, and what Node answers in the corners it does not test.

use orrery_core::expr::{EvalOptions, JsValue, check_expression, evaluate_condition, evaluate_expression};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn ctx() -> JsValue {
    JsValue::from(&json!({
        "vars": { "buildAttempt": 2, "maxBuildAttempts": 3, "failures": [] },
        "artifacts": { "review": { "data": { "verdict": "approve" } }, "spec": { "data": { "risk": "high" } } },
        "choice": "approve",
        "item": { "kind": "feature", "slug": "auth" },
        "steps": { "build": { "result": { "data": { "testsPassed": true } } } },
    }))
}

fn eval_in(src: &str, values: &JsValue) -> JsValue {
    match evaluate_expression(src, values, &EvalOptions::default()) {
        Ok(value) => value,
        Err(error) => panic!("{src}: {error}"),
    }
}

fn eval(src: &str, values: Value) -> JsValue {
    eval_in(src, &JsValue::from(&values))
}

fn js(value: Value) -> JsValue {
    JsValue::from(&value)
}

fn condition(src: &str) -> bool {
    evaluate_condition(src, &ctx(), &EvalOptions::default()).unwrap()
}

fn failure(src: &str) -> String {
    evaluate_expression(src, &ctx(), &EvalOptions::default())
        .unwrap_err()
        .message()
        .to_owned()
}

#[test]
fn preserves_explicit_workflow_string_coercion_independently_of_event_display() {
    let values = js(json!({ "object": { "a": 1 }, "array": [1, null, "Two"], "absent": null }));
    for (src, want) in [
        ("lower(object)", json!("[object object]")),
        ("upper(array)", json!("1,,TWO")),
        ("trim(absent)", json!("")),
        ("'value=' + object", json!("value=[object Object]")),
        ("object startsWith '[object'", json!(true)),
        ("object endsWith 'Object]'", json!(true)),
        ("object matches 'Object'", json!(true)),
        ("join([1, 2], object)", json!("1[object Object]2")),
        ("str(object)", json!("{\"a\":1}")),
    ] {
        assert_eq!(eval_in(src, &values), js(want), "{src}");
    }
}

#[test]
fn evaluates_comparisons_and_logic() {
    assert!(condition("choice == 'approve'"));
    assert!(condition(
        "vars.buildAttempt < vars.maxBuildAttempts && choice != 'reject'"
    ));
    assert!(condition(
        "artifacts.review.data.verdict == 'changes-requested' or steps.build.result.data.testsPassed"
    ));
    assert!(condition("!exists(artifacts.plan)"));
    assert!(!condition("len(vars.failures) > 0"));
}

#[test]
fn supports_in_contains_matches_ternary_and_arithmetic() {
    for (src, want) in [
        ("item.kind in ['feature', 'task']", json!(true)),
        ("'auth-api' contains 'auth'", json!(true)),
        ("artifacts.spec.data.risk matches '^(high|critical)$'", json!(true)),
        ("exists(artifacts.plan) ? 'ready' : 'blocked'", json!("blocked")),
        ("vars.buildAttempt + 1", json!(3)),
        ("'attempt ' + vars.buildAttempt", json!("attempt 2")),
        ("artifacts['review'].data.verdict", json!("approve")),
    ] {
        assert_eq!(eval_in(src, &ctx()), js(want), "{src}");
    }
}

#[test]
fn does_not_treat_a_hyphen_as_part_of_an_identifier_8() {
    assert_eq!(eval_in("vars.buildAttempt-1", &ctx()), js(json!(1)));
    assert_eq!(eval_in("vars.buildAttempt - 1", &ctx()), js(json!(1)));
    assert_eq!(eval_in("vars.maxBuildAttempts-vars.buildAttempt", &ctx()), js(json!(1)));
    assert_eq!(eval("iteration-1", json!({ "iteration": 5 })), js(json!(4)));
    assert!(condition("vars.buildAttempt-1 < vars.maxBuildAttempts"));
    // Hyphenated keys remain reachable via bracket access.
    let steps = json!({ "steps": { "review-verdict": { "result": "ok" } } });
    assert_eq!(eval("steps['review-verdict'].result", steps), js(json!("ok")));
}

#[test]
fn is_sandboxed() {
    assert_eq!(eval_in("vars.__proto__", &ctx()), JsValue::Undefined);
    assert_eq!(eval("constructor", json!({})), JsValue::Undefined);
    assert!(failure("eval('1')").contains("unknown function"));
}

#[test]
fn reports_syntax_errors_without_evaluating() {
    assert!(check_expression("a ==").unwrap().contains("unexpected token"));
    assert_eq!(check_expression("a == 1"), None);
    assert!(check_expression("'unterminated").unwrap().contains("unterminated"));
    for src in ["1e3", "0x10", ""] {
        assert!(check_expression(src).is_some(), "{src:?}");
    }
}

/// What the TypeScript evaluator, run in Node, answered for the same text.
#[test]
fn answers_as_node_does_in_the_corners() {
    assert_eq!(failure("range(1/0)"), "Invalid array length");
    assert_eq!(
        failure("'a' matches '('"),
        "Invalid regular expression: /(/: Unterminated group"
    );
    assert_eq!(eval("json(missing)", json!({})), JsValue::Undefined);
    assert_eq!(
        eval("trim(text)", json!({ "text": "\u{feff}\u{a0}x\u{85} " })),
        js(json!("x\u{85}"))
    );
    assert_eq!(eval("lower('İΣ')", json!({})), js(json!("i\u{307}ς")));
    for (src, want) in [("num('0x10')", 16.0), ("num(' 12 ')", 12.0), ("num('0b11')", 3.0)] {
        assert_eq!(eval(src, json!({})), JsValue::Number(want), "{src}");
    }
    assert!(matches!(eval("num('-0x1')", json!({})), JsValue::Number(n) if n.is_nan()));
}

/// JavaScript gives up when its stack is full; the same text must not end the daemon.
#[test]
fn refuses_text_nested_too_deeply() {
    let parens = |n: usize| format!("{}1{}", "(".repeat(n), ")".repeat(n));
    assert_eq!(check_expression(&parens(99)), None);
    assert_eq!(eval(&parens(99), json!({})), js(json!(1)));
    for src in [
        parens(100_000),
        "!".repeat(100_000) + "1",
        "[".repeat(100_000),
        "-".repeat(100_000) + "1",
    ] {
        assert!(check_expression(&src).is_some());
    }
    // A chain needs no stack, and stops where Node stops.
    let sum = |n: usize| vec!["1"; n].join("+");
    assert_eq!(eval(&sum(5_000), json!({})), js(json!(5_000)));
    assert_eq!(failure(&sum(100_000)), "Maximum call stack size exceeded");
    assert_eq!(
        failure(&format!("a{}", ".b".repeat(100_000))),
        "Maximum call stack size exceeded"
    );
    let chain = format!(
        "a{} == null and {}",
        "['b']".repeat(4_000),
        vec!["true"; 1_500].join(" and ")
    );
    assert_eq!(eval(&chain, json!({})), js(json!(true)));
}
