//! The TypeSafe "System One" wire shapes Orrery sends and reads (POST /v1/systemone), and the
//! provider port the `custom:jev-eval` executor calls so a test can script answers without a
//! network. Three question primitives (Choice, Score, Noul), evaluated in parallel against one
//! bounded `state`; the model returns typed answers, never text.

use std::fmt;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{AbortSignal, Json, OrreryError, Result};
use serde::Serialize;

use super::JevQuestion;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct JevRequest {
    pub state: Json,
    pub model: String,
    pub questions: IndexMap<String, JevQuestion>,
}

/// An answer after validation: the provider's fields, plus arithmetic Orrery adds deterministically.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum JevAnswer {
    Noul {
        noul: f64,
    },
    Choice {
        choice: String,
        probabilities: IndexMap<String, f64>,
        confidence: f64,
    },
    Score {
        score: f64,
        probabilities: IndexMap<String, f64>,
        confidence: f64,
        /// Number of rubric levels; `score` lies in `[0, levels - 1]`.
        levels: usize,
        /// `score / (levels - 1)`, so scores on different rubrics compare on one 0..1 scale.
        normalized: f64,
        /// The provider's own text about the levels, for people. Nothing in it is checked: decide nothing by it.
        #[serde(skip_serializing_if = "Option::is_none")]
        legend: Option<IndexMap<String, String>>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JevUsage {
    pub input_tokens: f64,
    pub output_tokens: f64,
}

/// A validated response. `model` is what the provider says it ran, which is what gets recorded.
#[derive(Clone, Debug, PartialEq)]
pub struct JevResponse {
    pub model: Option<String>,
    pub answers: IndexMap<String, JevAnswer>,
    pub usage: Option<JevUsage>,
}

/// The port the executor calls.
#[async_trait(?Send)]
pub trait JevProvider {
    /// The provider's raw JSON body, which the executor validates. Transport and HTTP failures are a
    /// [`JevProviderError`]; an aborted `signal` is its reason.
    async fn evaluate(&self, request: &JevRequest, signal: &AbortSignal) -> Result<Json>;

    /// A text of that body as it may be quoted or recorded, without the key of a provider that holds one. It
    /// is for what was validated already, or is refused: a text that it changed is not what the provider
    /// answered.
    fn without_key(&self, text: &str) -> String {
        text.to_owned()
    }
}

/// A transport or HTTP failure. `retryable` follows the API's guidance: 429/529/5xx and network errors are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JevProviderError {
    pub message: String,
    pub retryable: bool,
    pub status: Option<u16>,
}

impl JevProviderError {
    pub fn new(message: impl Into<String>, retryable: bool, status: Option<u16>) -> Self {
        JevProviderError {
            message: message.into(),
            retryable,
            status,
        }
    }
}

impl fmt::Display for JevProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for JevProviderError {}

impl From<JevProviderError> for OrreryError {
    fn from(error: JevProviderError) -> Self {
        OrreryError::foreign(error)
    }
}
