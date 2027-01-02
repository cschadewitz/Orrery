//! The TypeSafe HTTP API as a [`JevProvider`]: one POST to `/v1/systemone` with a bearer key. A test
//! can hand in a fake `fetch`. The key lives in this object and goes into the Authorization header and
//! nowhere else: not into errors, not into logs, not into anything the executor records. So a key that no
//! header can carry is refused here with words of our own, and an error that repeats the key is quoted
//! without it. A good answer is handed on as it came, to be checked for what it says; whoever quotes or
//! records it takes the key out with [`JevProvider::without_key`].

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
        response
            .json()
            .await
            .map_err(|_| JevProviderError::new("response body is not JSON", false, Some(status)).into())
    }

    fn without_key(&self, text: &str) -> String {
        match string::trim(&self.api_key) {
            "" => text.to_owned(),
            sent => text.replace(sent, "[REDACTED]"),
        }
    }
}

#[cfg(test)]
mod tests;
