//! Generated from packages/store/src/feedback-lane-store.ts by rust/schema-export. Do not edit.

use serde::Deserialize;
use serde::Serialize;

use orrery_model::generated::model_feedback_triggers::{FeedbackBatch, FeedbackDispatchIntent, FeedbackLane};

/// A lane as stored: its document id and the lane.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredFeedbackLane {
    pub id: String,
    pub lane: FeedbackLane,
}

/// A batch as stored: its document id (the batch id) and the batch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredFeedbackBatch {
    pub id: String,
    pub batch: FeedbackBatch,
}

/// A dispatch intent as stored: its document id (the batch id) and the intent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredFeedbackIntent {
    pub id: String,
    pub intent: FeedbackDispatchIntent,
}
