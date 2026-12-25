//! Consolidation's record (#1402, experimental flag `project-memory`; ADR 0012): the evidence of a
//! request, read from its program run and every run below it, for `memory_evidence` to bound.

use std::collections::{HashSet, VecDeque};

use orrery_base::Result;
use orrery_core::memory::{MemoryEvidenceResult, MemoryRecord, memory_evidence};
use orrery_model::{MEMORY_EVIDENCE_TYPES, OrreryEventPayload, OrreryEventType, Request};
use orrery_store::Stores;

/// At most this many runs of one request are read; deeper than any real request.
pub const MEMORY_EVIDENCE_MAX_RUNS: usize = 500;

#[derive(Clone, Debug, PartialEq)]
pub struct RequestEvidence {
    pub request: Request,
    /// The program run and every run below it that was read, in the order read.
    pub run_ids: Vec<String>,
    pub evidence: MemoryEvidenceResult,
}

/// The evidence of request `request_id`: the request and the events `memory_evidence` reads from its
/// program run and every child run spawned below it. `None` for a request Orrery does not have, or
/// one no run was started for. `request_by` is the person the request's run works for
/// (`MemoryService::consolidation_reader`), when one.
pub async fn request_evidence(
    stores: &Stores,
    request_id: &str,
    max_chars: Option<i64>,
    request_by: Option<&str>,
) -> Result<Option<RequestEvidence>> {
    let Some(request) = stores.requests.get(request_id).await? else {
        return Ok(None);
    };
    let Some(program) = request.program_run_id.clone().filter(|id| !id.is_empty()) else {
        return Ok(None);
    };
    let types: Vec<OrreryEventType> = std::iter::once(OrreryEventType::ChildSpawned)
        .chain(
            MEMORY_EVIDENCE_TYPES
                .iter()
                .filter_map(|kind| OrreryEventType::parse(kind)),
        )
        .collect();
    let mut run_ids = Vec::new();
    let mut seen = HashSet::from([program.clone()]);
    let mut queue = VecDeque::from([program]);
    let mut events = Vec::new();
    while run_ids.len() < MEMORY_EVIDENCE_MAX_RUNS
        && let Some(run_id) = queue.pop_front()
    {
        for event in stores.events.read_types(&run_id, &types).await? {
            let OrreryEventPayload::ChildSpawned(spawned) = &event.payload else {
                events.push(event);
                continue;
            };
            if seen.insert(spawned.child_run_id.clone()) {
                queue.push_back(spawned.child_run_id.clone());
            }
        }
        run_ids.push(run_id);
    }
    let record = MemoryRecord {
        request: Some(&request),
        request_by,
        events: &events,
    };
    let evidence = memory_evidence(&record, max_chars);
    Ok(Some(RequestEvidence {
        request,
        run_ids,
        evidence,
    }))
}
