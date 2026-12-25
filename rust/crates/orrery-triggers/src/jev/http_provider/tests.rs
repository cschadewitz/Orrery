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
