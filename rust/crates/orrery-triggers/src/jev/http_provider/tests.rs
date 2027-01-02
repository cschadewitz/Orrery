//! packages/integrations/test/jev-eval.test.ts, "JevHttpProvider".

use std::cell::RefCell;

use super::*;
use orrery_base::{AbortController, OrreryError, json};
use orrery_fetch::{FetchError, Response};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

fn request() -> JevRequest {
    let questions = json!({ "q": { "type": "noul", "instructions": "?" } });
    JevRequest {
        state: json!("x"),
        model: "jev-1.13.0".to_owned(),
        questions: json::from_value(questions).unwrap(),
    }
}

fn answering(status: u16, body: &'static str) -> JevHttpProvider {
    let fetch = async move |_: Request| Ok(Response::new(status, [("content-type", "application/json")], body));
    JevHttpProvider::with_fetch("k", None, Rc::new(fetch))
}

async fn error_of(provider: &JevHttpProvider) -> JevProviderError {
    let error = provider.evaluate(&request(), &AbortSignal::never()).await.unwrap_err();
    error.downcast_ref::<JevProviderError>().unwrap().clone()
}

#[test]
fn posts_the_request_as_json_to_the_default_endpoint() {
    local(async {
        let seen = Rc::new(RefCell::new(None));
        let kept = seen.clone();
        let fetch = async move |request: Request| {
            kept.replace(Some(request));
            Ok(Response::new(200, orrery_fetch::Headers::new(), r#"{"answers":{}}"#))
        };
        let provider = JevHttpProvider::with_fetch("k", None, Rc::new(fetch));
        let answer = provider.evaluate(&request(), &AbortSignal::never()).await.unwrap();
        assert_eq!(answer, json!({ "answers": {} }));
        let sent = seen.take().unwrap();
        assert_eq!(sent.url.as_str(), "https://api.typesafe.ai/v1/systemone");
        assert_eq!(sent.method, "POST");
        assert_eq!(sent.headers.get("authorization").as_deref(), Some("Bearer k"));
        assert_eq!(sent.headers.get("content-type").as_deref(), Some("application/json"));
        assert_eq!(
            sent.body.as_deref(),
            Some(&br#"{"state":"x","model":"jev-1.13.0","questions":{"q":{"type":"noul","instructions":"?"}}}"#[..])
        );
    });
}

#[test]
fn builds_its_endpoint_from_the_base_url_with_only_trailing_separators_removed() {
    let cases = [
        (None, "https://api.typesafe.ai/v1/systemone"),
        (Some("https://jev.test"), "https://jev.test/v1/systemone"),
        (Some("https://jev.test/"), "https://jev.test/v1/systemone"),
        (Some("https://jev.test///"), "https://jev.test/v1/systemone"),
        (Some("https://jev.test/proxy/"), "https://jev.test/proxy/v1/systemone"),
        (Some("https://jev.test//proxy"), "https://jev.test//proxy/v1/systemone"),
    ];
    for (base_url, endpoint) in cases {
        assert_eq!(JevHttpProvider::new("k", base_url).endpoint, endpoint);
    }
}

#[test]
fn says_which_http_failures_are_worth_another_try() {
    local(async {
        for (status, retryable) in [
            (429, true),
            (529, true),
            (500, true),
            (503, true),
            (401, false),
            (422, false),
        ] {
            let expected = JevProviderError::new(format!("HTTP {status}: no"), retryable, Some(status));
            assert_eq!(error_of(&answering(status, "no")).await, expected);
        }
        assert_eq!(error_of(&answering(401, "")).await.message, "HTTP 401");
    });
}

#[test]
fn quotes_no_more_than_the_start_of_an_error_body() {
    local(async {
        let long: &'static str = Box::leak("é".repeat(1000).into_boxed_str());
        let message = error_of(&answering(500, long)).await.message;
        assert_eq!(message, format!("HTTP 500: {}", "é".repeat(400)));
    });
}

#[test]
fn treats_a_network_failure_as_retryable_and_a_body_that_is_not_json_as_not() {
    local(async {
        let down = async |_: Request| Err(FetchError::failed("connection refused").into());
        let down = JevHttpProvider::with_fetch("k", None, Rc::new(down));
        let expected = JevProviderError::new("request failed: fetch failed", true, None);
        assert_eq!(error_of(&down).await, expected);
        let expected = JevProviderError::new("response body is not JSON", false, Some(200));
        assert_eq!(error_of(&answering(200, "<html>")).await, expected);
        let nowhere = JevHttpProvider::new("k", Some("nowhere"));
        let expected = "request failed: Failed to parse URL from nowhere/v1/systemone";
        assert_eq!(error_of(&nowhere).await.message, expected);
    });
}

#[test]
fn refuses_a_key_that_no_header_can_carry_without_quoting_it() {
    local(async {
        for key in [
            "sk-live\nSECRET",
            "sk-live\r\nx-more: SECRET",
            "sk-live\0SECRET",
            "sk-live-SECRET\u{2026}",
        ] {
            let provider = JevHttpProvider::new(key, Some("http://127.0.0.1:9"));
            let message = "the API key holds a character that an HTTP header cannot carry";
            assert_eq!(error_of(&provider).await, JevProviderError::new(message, false, None));
        }
    });
}

#[test]
fn takes_its_key_out_of_what_an_api_or_the_network_answers() {
    local(async {
        let refused = |body: String| {
            let fetch = async move |_: Request| Ok(Response::new(401, orrery_fetch::Headers::new(), body.clone()));
            JevHttpProvider::with_fetch("sk-live-SECRET", None, Rc::new(fetch))
        };
        let message = error_of(&refused("bad key sk-live-SECRET".to_owned())).await.message;
        assert_eq!(message, "HTTP 401: bad key [REDACTED]");
        // The key lies across the end of the excerpt: none of it is quoted.
        let start = "x".repeat(395);
        let message = error_of(&refused(format!("{start}sk-live-SECRET"))).await.message;
        assert_eq!(message, format!("HTTP 401: {start}[REDA"));
        let down = async |_: Request| Err(OrreryError::plain("no route for sk-live-SECRET"));
        let down = JevHttpProvider::with_fetch("sk-live-SECRET", None, Rc::new(down));
        assert_eq!(error_of(&down).await.message, "request failed: no route for [REDACTED]");
    });
}

#[test]
fn leaves_the_questions_own_words_in_an_answer_when_the_key_is_one_of_them() {
    local(async {
        let answer = |legend: &str| {
            let q = json!({ "type": "choice", "choice": "none", "probabilities": { "none": 1, "some": 0 }, "legend": { "0": legend } });
            json!({ "model": "jev-1.13.0", "answers": { "q": q } })
        };
        let body = answer("none left");
        let fetch = async move |_: Request| Ok(Response::json_of(200, &body));
        // A server that wants no key was given one.
        let provider = JevHttpProvider::with_fetch("none", None, Rc::new(fetch));
        let criteria = json!({ "none": "Not one", "some": "One or more" });
        let asked = json!({ "q": { "type": "choice", "instructions": "?", "criteria": criteria } });
        let request = JevRequest {
            questions: json::from_value(asked).unwrap(),
            ..request()
        };
        let given = provider.evaluate(&request, &AbortSignal::never()).await.unwrap();
        assert_eq!(given, answer("[REDACTED] left"));
    });
}

#[test]
fn sends_a_key_that_ends_in_a_line_break_as_a_header_drops_it() {
    local(async {
        let seen = Rc::new(RefCell::new(None));
        let kept = seen.clone();
        let fetch = async move |request: Request| {
            kept.replace(request.headers.get("authorization"));
            Ok(Response::new(200, orrery_fetch::Headers::new(), r#"{"answers":{}}"#))
        };
        let provider = JevHttpProvider::with_fetch("k\n", None, Rc::new(fetch));
        provider.evaluate(&request(), &AbortSignal::never()).await.unwrap();
        assert_eq!(seen.take().as_deref(), Some("Bearer k"));
    });
}

#[test]
fn lets_the_callers_abort_through_untouched() {
    local(async {
        let controller = Rc::new(AbortController::new());
        let signal = controller.signal();
        let fetch = async move |request: Request| {
            controller.abort(OrreryError::plain("run cancelled"));
            request.signal.check()?;
            unreachable!("the signal is aborted")
        };
        let provider = JevHttpProvider::with_fetch("k", None, Rc::new(fetch));
        let error = provider.evaluate(&request(), &signal).await.unwrap_err();
        assert_eq!(error.message(), "run cancelled");
        assert!(error.downcast_ref::<JevProviderError>().is_none());
    });
}
