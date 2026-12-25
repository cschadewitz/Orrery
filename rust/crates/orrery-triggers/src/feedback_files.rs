//! Where the stages after intake keep what they write under a store, and the stores over it: the
//! pipeline writes these files, the reads read them. The same files on every store backend.
//!
//! From packages/cli/src/feedback-pipeline.ts, whose other half is `feedback_pipeline`.

use std::rc::Rc;

use orrery_base::node_path;
use orrery_store::generated::feedback_lane_store::{StoredFeedbackBatch, StoredFeedbackIntent};
use orrery_store::{
    EFFECT_OUTBOX_DIR, FeedbackEffectRecord, FeedbackLaneStore, JsonFileDocumentStore, JsonlDurableInbox,
    JsonlDurableInboxOptions, StoredFeedbackFence, feedback_effect_record_schema, stored_feedback_batch_schema,
    stored_feedback_fence_schema, stored_feedback_intent_schema, stored_feedback_lane_schema,
};

/// The files under `<store>/feedback`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackLaneFiles {
    pub lanes: String,
    pub batches: String,
    pub intents: String,
    /// The durable counter of the lane fence.
    pub fence: String,
}

/// Where the lanes, batches, intents and the lane fence counter live under a store.
pub fn feedback_lane_files(store_dir: &str) -> FeedbackLaneFiles {
    let file = |name| node_path::join(&[store_dir, "feedback", name]);
    FeedbackLaneFiles {
        lanes: file("lanes.json"),
        batches: file("batches.json"),
        intents: file("intents.json"),
        fence: file("dispatch.json"),
    }
}

/// The sealed batches of a store.
pub fn feedback_batches(store_dir: &str) -> JsonFileDocumentStore<StoredFeedbackBatch> {
    JsonFileDocumentStore::new(feedback_lane_files(store_dir).batches, stored_feedback_batch_schema)
}

/// The dispatch intents of a store.
pub fn feedback_intents(store_dir: &str) -> JsonFileDocumentStore<StoredFeedbackIntent> {
    JsonFileDocumentStore::new(feedback_lane_files(store_dir).intents, stored_feedback_intent_schema)
}

/// The lane fence counter of a store.
pub fn feedback_fence(store_dir: &str) -> JsonFileDocumentStore<StoredFeedbackFence> {
    JsonFileDocumentStore::new(feedback_lane_files(store_dir).fence, stored_feedback_fence_schema)
}

/// The lane store over a store directory: the files the pipeline writes and the reads read.
pub fn feedback_lane_store(store_dir: &str) -> FeedbackLaneStore {
    let lanes = JsonFileDocumentStore::new(feedback_lane_files(store_dir).lanes, stored_feedback_lane_schema);
    FeedbackLaneStore::new(
        Rc::new(lanes),
        Rc::new(feedback_batches(store_dir)),
        Some(Rc::new(feedback_intents(store_dir))),
    )
}

/// The effect outbox inbox over a store directory.
pub fn feedback_outbox_inbox(store_dir: &str) -> Rc<JsonlDurableInbox<FeedbackEffectRecord>> {
    Rc::new(JsonlDurableInbox::new(
        node_path::join(&[store_dir, EFFECT_OUTBOX_DIR]),
        feedback_effect_record_schema,
        JsonlDurableInboxOptions::default(),
    ))
}
