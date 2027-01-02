//! The TypeSafe HTTP API as a [`JevProvider`]: one POST to `/v1/systemone` with a bearer key. A test
//! can hand in a fake `fetch`. The key lives in this object and goes into the Authorization header and
//! nowhere else: not into errors, not into logs, not into anything the executor records. So a key that no
//! header can carry is refused here with words of our own, and an answer that repeats the key, be it an
//! error or a good one, is handed on without it.

use std::collections::HashSet;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Json, Result};
use orrery_fetch::{Fetch, Request, Url, system_fetch};
use orrery_js::{json, string};
use orrery_protocol::url_text::without_trailing_slashes;

use super::{JevProvider, JevProviderError, JevRequest};

pub const DEFAULT_JEV_BASE_URL: &str = "https://api.typesafe.ai";

/// How much of an error body to quote back; enough to read, not enough to be a payload.
const BODY_EXCERPT: isize = 400;

/// The names that an answer has by its format, the numbers of a score's levels (at most ten) included.
const WIRE_NAMES: &str = "answers model usage input_tokens output_tokens type noul choice score probabilities confidence legend 0 1 2 3 4 5 6 7 8 9";

/// Adds every text and every name in `value` to `texts`.
fn texts_in<'a>(value: &'a Json, texts: &mut HashSet<&'a str>) {
    match value {
        Json::String(text) => {
            texts.insert(text);
        }
        Json::Array(items) => items.iter().for_each(|item| texts_in(item, texts)),
        Json::Object(entries) => {
            for (name, item) in entries {
                texts.insert(name);
                texts_in(item, texts);
            }
        }
        _ => {}
    }
}

pub struct JevHttpProvider {
    /// Where it posts: the base URL's origin and path, then always `/v1/systemone`.
    pub endpoint: String,
    api_key: String,
    fetch: Rc<dyn Fetch>,
}

impl JevHttpProvider {
    pub fn new(api_key: impl Into<String>, base_url: Option<&str>) -> Self {
        Self::with_fetch(api_key, base_url, system_fetch())
    }

    pub fn with_fetch(api_key: impl Into<String>, base_url: Option<&str>, fetch: Rc<dyn Fetch>) -> Self {
        let base = without_trailing_slashes(base_url.unwrap_or(DEFAULT_JEV_BASE_URL));
        JevHttpProvider {
            endpoint: format!("{base}/v1/systemone"),
            api_key: api_key.into(),
            fetch,
        }
    }

    fn request(&self, request: &JevRequest, signal: &AbortSignal) -> Result<Request> {
        let authorization = self.authorization()?;
        let url = Url::parse(&self.endpoint).map_err(|_| {
            JevProviderError::new(
                format!("request failed: Failed to parse URL from {}", self.endpoint),
                true,
                None,
            )
        })?;
        Ok(Request::new("POST", url)
            .header("authorization", authorization)
            .header("content-type", "application/json")
            .body(string::to_utf8(&json::stringify(request)).into_owned())
            .signal(signal.clone()))
    }

    /// The header's value, or a refusal where `new Headers()` of the TypeScript refuses it: a line break
    /// or a zero byte inside it, or a character that is more than a byte. White space at its end is dropped.
    fn authorization(&self) -> Result<String> {
        let value = format!("Bearer {}", self.api_key.trim_end_matches(['\t', '\n', '\r', ' ']));
        if value.chars().any(|c| matches!(c, '\0' | '\n' | '\r' | '\u{100}'..)) {
            let message = "the API key holds a character that an HTTP header cannot carry";
            return Err(JevProviderError::new(message, false, None).into());
        }
        Ok(value)
    }

    /// The answer with the key taken out of every text and every name in it. What the question says itself,
    /// and the names of the wire format, stay: the answer is checked against those, and a server that wants
    /// no key may have been given one that is a word in them, such as `none`.
    fn answer_without_key(&self, value: Json, asked: &HashSet<&str>) -> Json {
        let clean = |text: String| match asked.contains(text.as_str()) {
            true => text,
            false => self.without_key(&text),
        };
        match value {
            Json::String(text) => Json::String(clean(text)),
            Json::Array(items) => items
                .into_iter()
                .map(|item| self.answer_without_key(item, asked))
                .collect(),
            Json::Object(entries) => entries
                .into_iter()
                .map(|(name, item)| (clean(name), self.answer_without_key(item, asked)))
                .collect(),
            value => value,
        }
    }

    fn without_key(&self, text: &str) -> String {
        match string::trim(&self.api_key) {
            "" => text.to_owned(),
            sent => text.replace(sent, "[REDACTED]"),
        }
    }
}

#[async_trait(?Send)]
impl JevProvider for JevHttpProvider {
    /// The timeout is the caller's: the executor's `signal` folds the node's `timeoutMs` in with the
    /// run's cancellation.
    async fn evaluate(&self, request: &JevRequest, signal: &AbortSignal) -> Result<Json> {
        let response = match self.fetch.fetch(self.request(request, signal)?).await {
            Ok(response) => response,
            Err(error) if signal.aborted() => return Err(error),
            Err(error) => {
                let message = format!("request failed: {}", self.without_key(error.message()));
                return Err(JevProviderError::new(message, true, None).into());
            }
        };
        let status = response.status;
        if !response.ok() {
            let text = self.without_key(&response.text().await.unwrap_or_default());
            let text = string::slice(&text, 0, Some(BODY_EXCERPT));
            let text = if text.is_empty() { text } else { format!(": {text}") };
            let retryable = status == 429 || status >= 500;
            return Err(JevProviderError::new(format!("HTTP {status}{text}"), retryable, Some(status)).into());
        }
        let answer = response
            .json()
            .await
            .map_err(|_| JevProviderError::new("response body is not JSON", false, Some(status)))?;
        let questions = json::to_value(&request.questions);
        let mut asked: HashSet<&str> = WIRE_NAMES.split(' ').collect();
        asked.insert(&request.model);
        texts_in(&questions, &mut asked);
        Ok(self.answer_without_key(answer, &asked))
    }
}

#[cfg(test)]
mod tests;
