//! The reusable store conformance suite (#338): every guarantee of the seven store seams that
//! `docs/contracts/store-contracts-v1.md` promises, run against one backend. A crate with a backend
//! mounts this directory at the root of its test program, implements [`Backend`] and calls
//! `conformance_tests!` with it:
//!
//! ```ignore
//! #[macro_use]
//! #[path = "../../../orrery-store/tests/conformance/mod.rs"]
//! mod conformance;
//!
//! mod sqlite {
//!     conformance_tests!(super::SqliteBackend);
//! }
//! ```
//!
//! Nothing in the suite knows which backend it is testing beyond the capability matrix it declares. A
//! capability the matrix marks unsupported is tested too: the gate must say `NOT_SUPPORTED` rather
//! than hand back something weaker. Some cases pin guarantees that shipped earlier (gap-free append
//! ordering #97, single-writer leases and fencing #101/#267, document lost-update protection
//! #196/#197); they are here so a new backend inherits them, not because this suite introduced them.

use std::rc::Rc;

use orrery_base::{ErrorCode, FakeClock, Json, OrreryError, Result, json};
use orrery_model::OrreryEventInput;
use orrery_store::{ArtifactIndex, Document, DocumentStore, StoreCapability, StoreCapabilityMatrix, Stores};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub mod artifacts;
pub mod capabilities;
pub mod claims;
pub mod documents;
pub mod events;
pub mod leases;
pub mod mailbox;
pub mod memory;
pub mod workflows;

/// One empty store root, opened as often as a test needs. Dropping it closes and removes it.
pub trait Backend {
    const CAPABILITIES: StoreCapabilityMatrix;

    fn create() -> Self;

    fn clock(&self) -> &FakeClock;

    /// A handle on this root. A backend that is `crossProcess` returns a *new* handle each call, with
    /// no state shared in memory, so two handles stand in for two processes; an in-process backend
    /// returns the same one.
    fn stores(&self) -> Stores;

    /// The document collection `docs` on this root; a new handle per call, as `stores()`.
    fn docs(&self) -> Rc<dyn DocumentStore<Doc>>;

    /// The index of a backend with an orphan inventory, which commits a put through it.
    fn artifact_index(&self) -> Option<Rc<dyn ArtifactIndex>>;

    /// The root on disk, for a backend that has one.
    fn dir(&self) -> Option<&str>;
}

/// Run every test of the suite on `$backend`. A test that is missing here is dead code, and says so.
macro_rules! conformance_tests {
    ($backend:ty) => {
        conformance_tests! { @ $backend:
            capabilities {
                declares_a_contract_version_for_every_seam
                the_stores_it_opens_carry_the_same_matrix
                refuses_every_unsupported_capability_explicitly
                the_optional_event_store_methods_exist_exactly_when_the_matrix_says_so
                a_unit_of_work_commits_every_collection_together_or_is_refused
            }
            documents {
                creates_reads_replaces_lists_and_deletes
                an_acknowledged_write_is_visible_through_another_handle
                versions_follow_content_stable_across_handles_and_new_on_change
                create_if_absent_succeeds_once_and_a_second_create_sees_the_winner
                of_two_concurrent_compare_and_swaps_on_one_version_exactly_one_succeeds
                a_no_op_write_does_not_consume_the_version
                a_stale_version_cannot_update_or_delete_and_the_current_one_can
                a_duplicate_conditional_request_is_detectable_and_a_rebased_retry_succeeds
                put_cas_and_delete_queued_together_on_one_handle_resolve_in_call_order
                owns_its_documents_mutating_a_returned_one_changes_neither_the_store_nor_a_version
                unconditional_writes_from_several_handles_are_never_lost_196
                typed_queries_filter_on_fields_and_paginate_deterministically_by_id
                a_batch_is_all_or_nothing_to_a_concurrent_reader
            }
            events {
                sequences_each_run_gap_free_from_0_under_concurrent_appends_from_several_handles_97
                an_unknown_run_is_empty_not_an_error
                pages_forward_and_backward_deterministically_filtering_before_the_limit
                notifies_subscribers_only_once_the_event_is_readable_through_another_handle
                sequences_each_plan_gap_free_under_concurrent_appends_from_several_handles
            }
            memory {
                sequences_each_journal_gap_free_under_concurrent_appends_from_several_handles
                checks_every_append_against_the_entries_it_follows_and_writes_nothing_it_refuses
                refuses_a_journal_id_that_could_name_a_path_or_another_spelling_of_one
                keeps_journals_with_different_ids_apart
                never_lets_a_caller_change_history_through_an_event_it_was_given
                purges_a_forgotten_entrys_content_to_redacted_events_at_the_same_seq
                redacts_the_secrets_it_is_given_from_every_text_it_writes_and_nothing_else
                takes_secrets_in_the_shape_run_redaction_does
                never_appends_a_record_only_a_purge_writes
                refuses_to_purge_an_entry_that_is_not_forgotten_and_leaves_the_journal_as_it_was
                purges_atomically_against_appends_from_other_handles
            }
            mailbox {
                says_whether_it_is_durable_as_its_matrix_does_and_the_production_gate_follows_it
                appends_at_the_gap_free_seq_the_decision_saw_and_reads_back_exactly_what_it_wrote
                writes_nothing_when_the_decision_is_nothing_or_the_reducer_refuses
                keeps_scopes_apart
                orders_concurrent_writers_each_decision_is_made_against_the_state_it_is_written_after
                survives_a_reopen_a_new_handle_reads_what_an_acknowledged_append_wrote
                binds_a_journal_to_the_scope_it_is_stored_under
                refuses_what_is_not_a_scope_id_and_one_scopes_other_spelling
                refuses_a_malformed_proposal_and_a_record_too_large_as_itself_not_as_a_limit
                hands_out_a_state_no_caller_can_change_so_later_decisions_see_only_the_journal
                fails_every_read_not_only_state_on_a_log_that_does_not_replay_or_names_another_scope
                binds_its_cache_to_the_log_it_folded_not_only_to_its_length
                never_makes_another_writers_unterminated_event_reader_visible_from_a_refused_write
                ignores_a_torn_last_line_and_fails_a_read_on_a_log_that_does_not_replay
            }
            artifacts {
                round_trips_text_and_binary_bodies_and_queries_the_index
                a_missing_artifact_is_artifact_missing
                a_re_put_is_idempotent_and_identical_bodies_share_one_blob
                refuses_a_body_that_does_not_match_its_content_hash_indexing_nothing
                a_blob_whose_metadata_write_failed_stays_invisible_is_inventoried_and_a_retry_adopts_it
            }
            claims {
                exactly_one_of_several_concurrent_claimants_wins_and_every_one_is_told_who
                a_retried_claim_by_the_same_owner_is_idempotent
                a_non_owner_cannot_release_the_owner_can_and_the_item_is_free_again
            }
            leases {
                exactly_one_of_several_concurrent_holders_acquires_101
                the_same_holder_re_acquires_by_refreshing_not_by_conflicting
                a_lapsed_holder_is_taken_over_and_fenced_out_of_every_write_267
                force_release_removes_whatever_holds_the_resource
            }
            workflows {
                the_first_definition_written_for_a_version_wins_even_under_concurrent_writers
                lists_versions_in_a_stable_order_and_isolates_readers_from_each_other
            }
        }
    };
    (@ $backend:ty: $($area:ident { $($name:ident)* })*) => {
        $(mod $area {
            #[allow(unused_imports)]
            use super::*;
            $(
                #[tokio::test(flavor = "local")]
                async fn $name() {
                    $crate::conformance::$area::$name::<$backend>().await;
                }
            )*
        })*
    };
}

fn offers<B: Backend>(capability: StoreCapability) -> bool {
    B::CAPABILITIES.offers(capability)
}

/// The document of the suite's collection.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Doc {
    pub id: String,
    pub owner: String,
    pub n: i64,
    pub tags: Vec<String>,
}

impl Document for Doc {
    fn id(&self) -> &str {
        &self.id
    }
}

fn doc(id: &str, owner: &str, n: i64) -> Doc {
    Doc {
        id: id.to_owned(),
        owner: owner.to_owned(),
        n,
        tags: Vec::new(),
    }
}

/// A typed value from what TypeScript writes as an object literal.
#[track_caller]
fn typed<T: DeserializeOwned>(raw: Json) -> T {
    orrery_js::json::from_value(raw).unwrap()
}

#[track_caller]
fn refused<T>(result: Result<T>, code: ErrorCode) -> OrreryError {
    let error = result
        .err()
        .unwrap_or_else(|| panic!("expected {}, but it succeeded", code.as_str()));
    assert!(error.is(code.clone()), "expected {}, got {error:?}", code.as_str());
    error
}

/// What `Promise.all` answers.
#[track_caller]
fn all<T>(results: Vec<Result<T>>) -> Vec<T> {
    results.into_iter().map(Result::unwrap).collect()
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

fn run_created(run_id: &str) -> OrreryEventInput {
    typed(json!({
        "type": "run.created",
        "runId": run_id,
        "payload": {
            "workflowId": "w", "workflowVersion": "1", "workspace": { "hostId": "local", "cwd": "/" }, "vars": {},
        },
    }))
}

fn run_started(run_id: &str) -> OrreryEventInput {
    typed(json!({ "type": "run.started", "runId": run_id, "payload": {} }))
}

/// Whether any file under `dir` holds `text`.
fn on_disk(dir: &str, text: &str) -> bool {
    std::fs::read_dir(dir).unwrap().any(|entry| {
        let path = entry.unwrap().path();
        if path.is_dir() {
            return on_disk(path.to_str().unwrap(), text);
        }
        let bytes = std::fs::read(&path).unwrap();
        bytes.windows(text.len()).any(|window| window == text.as_bytes())
    })
}
