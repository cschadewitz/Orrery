//! Generated from packages/store/src/feedback-lane-store.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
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

/// `StoredFeedbackLaneSchema`
pub static STORED_FEEDBACK_LANE_SCHEMA: Schema = Schema::at(&super::GRAPH, 84);
/// `StoredFeedbackBatchSchema`
pub static STORED_FEEDBACK_BATCH_SCHEMA: Schema = Schema::at(&super::GRAPH, 85);
/// `StoredFeedbackIntentSchema`
pub static STORED_FEEDBACK_INTENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 86);
orrery_schema::parsed!(StoredFeedbackLane, STORED_FEEDBACK_LANE_SCHEMA);
orrery_schema::parsed!(StoredFeedbackBatch, STORED_FEEDBACK_BATCH_SCHEMA);
orrery_schema::parsed!(StoredFeedbackIntent, STORED_FEEDBACK_INTENT_SCHEMA);
