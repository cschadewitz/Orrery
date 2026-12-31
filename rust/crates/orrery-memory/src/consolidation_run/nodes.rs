//! The workflow's two nodes: the record as the prompt shows it, and the check and the write.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, JsonObject, Logger, OrreryError, Result, json};
use orrery_core::memory::{
    MemoryAdmissionContext, MemoryCounts, MemoryEvidence, MemoryEvidenceOrigin, MemoryPinSuggestion,
    MemoryPromotionMove, MemoryRecordOwner, MemorySessionPlace, check_consolidation,
};
use orrery_hooks::lifecycle::completion_gates::{MemoryAdmittingContext, memory_admitting_gate};
use orrery_model::{
    ArtifactRef, HookEventName, MemoryEntry, MemoryOwner, MemoryStatus, MemoryVisibility, OrreryEventPayload,
    OrreryEventType, VarsSet,
};
use orrery_run::step::{NodeExecutor, NodeExecutorRegistry, StepContext, StepEffect, StepOutcome};
use orrery_store::{MemoryAppendOptions, WriteGuard};

use super::{
    AdmittedMemory, MEMORY_CANDIDATES_KIND, MEMORY_CONSOLIDATION_VAR, MEMORY_CONSOLIDATOR_ROLE, MEMORY_RECORD_VAR,
    MemoryConsolidationSettings, MemoryConsolidationSource, ended,
};
use crate::consolidation::{RequestEvidence, request_evidence};
use crate::service::{
    ConsolidateOptions, ConsolidationReader, ConsolidationWritten, MemoryAdmissionResult, MemoryAdmitOptions,
    MemoryPromoteOptions, MemoryPromotionResult,
};

/// The `memory` configuration a step's run was admitted under, which the orchestrator puts among
/// the step's services; `None` for a run outside any generation. For a node that must not act wider
/// than its admission, alongside the live configuration.
pub struct AdmittedMemoryReader(pub Rc<dyn Fn() -> Option<AdmittedMemory>>);

/// The request a consolidation run was launched for, when the run may consolidate at all, and the
/// request's program run.
async fn launched(ctx: &dyn StepContext) -> Result<(String, String)> {
    let run = ctx.run();
    let created = ctx
        .stores()
        .events
        .read_types(&run.id, &[OrreryEventType::RunCreated])
        .await?;
    let created = match created.into_iter().next().map(|event| event.payload) {
        Some(OrreryEventPayload::RunCreated(created))
            if created.parent_run_id.is_none() && created.actor.is_none() && created.origin.is_none() =>
        {
            created
        }
        _ => {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "only Orrery starts a memory consolidation",
            ));
        }
    };
    // As launched: the private record's copy when there is one, else the run's creation event.
    // Never the working vars, which a step may change.
    let launch = match run.launch_var(MEMORY_CONSOLIDATION_VAR) {
        Some(Json::Null) | None => created.vars.get(MEMORY_CONSOLIDATION_VAR).cloned().unwrap_or_default(),
        Some(launch) => launch,
    };
    let request_id = launch.get("requestId").and_then(Json::as_str);
    let refused = |message: &str| {
        let mut details = JsonObject::new();
        if let Some(id) = request_id {
            details.insert("requestId".to_owned(), json!(id));
        }
        OrreryError::new(ErrorCode::RunState, message).with_details(Json::Object(details))
    };
    let request = match request_id {
        Some(id) => ctx.stores().requests.get(id).await?,
        None => None,
    };
    let request = request.filter(|request| ended(request.status));
    let Some((id, program_run_id)) =
        request.and_then(|request| Some((request.id, request.program_run_id.filter(|id| !id.is_empty())?)))
    else {
        return Err(refused("a consolidation needs a request that has ended"));
    };
    // The run is shown to the audience its vars name; it must be the request's own program run.
    if launch.get("runId").and_then(Json::as_str) != Some(&*program_run_id) {
        return Err(refused("a consolidation must name the request's program run"));
    }
    Ok((id, program_run_id))
}

/// What a consolidation run works on, read again by each of its nodes.
struct Record {
    program_run_id: String,
    reader: ConsolidationReader,
    evidence: RequestEvidence,
    settings: MemoryConsolidationSettings,
    place: MemorySessionPlace,
    admitted: Option<AdmittedMemory>,
}

fn off(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::NotSupported, message)
}

async fn record(ctx: &dyn StepContext, source: Option<&MemoryConsolidationSource>) -> Result<Record> {
    // An eval trial (#2465) reads no project memory and adds none, whatever workflow it tests.
    if ctx.run().state.borrow().run.eval_trial.is_some() {
        return Err(off("an eval trial does not read or write project memory"));
    }
    let admitted = (ctx.services().get::<AdmittedMemoryReader>()).and_then(|admitted| (admitted.0)());
    let is_off = || off("memory consolidation is off");
    let source = source.ok_or_else(is_off)?;
    (source.settings)(admitted.as_ref()).ok_or_else(is_off)?;
    let (request_id, program_run_id) = launched(ctx).await?;
    // Read again: either may have changed while the request was read.
    let settings = (source.settings)(admitted.as_ref()).ok_or_else(is_off)?;
    let place = (source.place)(admitted.as_ref());
    let reader = source.memory.consolidation_reader(&program_run_id, &place).await?;
    let nobody = "the request works for nobody; it is consolidated for no one";
    let reader = reader.ok_or_else(|| OrreryError::new(ErrorCode::RunState, nobody))?;
    let chars = Some(settings.evidence_chars);
    let evidence = request_evidence(ctx.stores(), &request_id, chars, Some(&reader.person)).await?;
    let evidence = evidence.ok_or_else(|| OrreryError::new(ErrorCode::RunState, "the request has no record"))?;
    Ok(Record {
        program_run_id,
        reader,
        evidence,
        settings,
        place,
        admitted,
    })
}

/// A node that did nothing, and says why.
fn refusal(code: impl Into<ErrorCode>, message: impl Into<String>) -> StepOutcome {
    StepOutcome::failed(code, message)
        .with_details(json!({}))
        .with_effect(StepEffect::None)
}

fn refused(error: &OrreryError) -> StepOutcome {
    refusal(error.code().clone(), error.message())
}

/// The notes a consolidator is shown: shared and shareable ones only. Never a person's own, and never
/// a private shared note, even where a brief may carry one: what it is shown is kept in the run's
/// record, which its request's readers may read without any memory access. The deterministic
/// reconcile still sees every note the person has.
pub fn shown_notes(entries: &[MemoryEntry]) -> Vec<&MemoryEntry> {
    let shown = |entry: &&MemoryEntry| {
        matches!(entry.owner, MemoryOwner::Shared(_))
            && matches!(entry.status, MemoryStatus::Active | MemoryStatus::Stale)
            && entry.visibility == MemoryVisibility::Shareable
    };
    entries.iter().filter(shown).collect()
}

/// The record as the prompt shows it: one block per item, its id and kind to cite it by.
pub fn render_evidence(items: &[MemoryEvidence]) -> String {
    let blocks = items.iter().map(|item| {
        let whose = match item.origin {
            MemoryEvidenceOrigin::Person => "a person's words".to_owned(),
            origin => format!("{}'s words", origin.as_str()),
        };
        let context = item.context.as_deref().filter(|context| !context.is_empty());
        let context = context.map_or(String::new(), |context| format!("\n({})", context.replace('\n', "; ")));
        let text = if item.text.is_empty() {
            "(no words of its own)"
        } else {
            &item.text
        };
        format!(
            "### {} · {} · {whose} · {}{context}\n{text}",
            item.id, item.kind, item.at
        )
    });
    blocks.collect::<Vec<_>>().join("\n\n")
}

pub fn render_notes(entries: &[&MemoryEntry]) -> String {
    if entries.is_empty() {
        return "(none)".to_owned();
    }
    let lines = entries.iter().map(|entry| {
        let topic = entry.topic.as_deref().filter(|topic| !topic.is_empty());
        format!(
            "- {} [{}{} · {} · {}] {}",
            entry.id,
            entry.kind.as_str(),
            topic.map_or(String::new(), |topic| format!(" · {topic}")),
            entry.status.as_str(),
            entry.trust.as_str(),
            entry.text.replace('\n', " ")
        )
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// `custom:memory-evidence`: publish the record and the notes for the consolidator's prompt.
struct EvidenceExecutor {
    source: Option<MemoryConsolidationSource>,
}

pub fn memory_evidence_executor(source: Option<MemoryConsolidationSource>) -> Rc<dyn NodeExecutor> {
    Rc::new(EvidenceExecutor { source })
}

impl EvidenceExecutor {
    async fn publish(&self, ctx: &dyn StepContext) -> Result<StepOutcome> {
        let Record { reader, evidence, .. } = record(ctx, self.source.as_ref()).await?;
        let shown = shown_notes(&reader.entries);
        let (request, evidence) = (&evidence.request, &evidence.evidence);
        let vars = json!({
            "requestId": request.id,
            "key": evidence.key,
            "evidence": render_evidence(&evidence.items),
            "omitted": evidence.omitted,
            "notes": render_notes(&shown),
        });
        let vars = [(MEMORY_RECORD_VAR.to_owned(), vars)].into_iter().collect();
        ctx.emit(VarsSet { vars }.into()).await?;
        Ok(completed(json!({
            "items": evidence.items.len(),
            "omitted": evidence.omitted,
            "notes": shown.len(),
        })))
    }
}

#[async_trait(?Send)]
impl NodeExecutor for EvidenceExecutor {
    fn node_type(&self) -> &str {
        "custom:memory-evidence"
    }
    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        Ok(self.publish(&*ctx).await.unwrap_or_else(|error| refused(&error)))
    }
}

fn completed(data: Json) -> StepOutcome {
    match data {
        Json::Object(data) => StepOutcome::completed_data(data),
        _ => StepOutcome::completed_data(JsonObject::new()),
    }
}

/// `custom:memory-consolidate`: check the consolidator's answer and write what survives.
struct ConsolidateExecutor {
    source: Option<MemoryConsolidationSource>,
    logger: Option<Rc<dyn Logger>>,
}

pub fn memory_consolidate_executor(
    source: Option<MemoryConsolidationSource>,
    logger: Option<Rc<dyn Logger>>,
) -> Rc<dyn NodeExecutor> {
    Rc::new(ConsolidateExecutor { source, logger })
}

/// What the consolidator answered, checked against the record it was shown.
struct Answer {
    agent_id: String,
    candidates: Json,
}

impl ConsolidateExecutor {
    /// The consolidator's answer, or why it does not count.
    async fn answer(&self, ctx: &dyn StepContext, key: &str) -> Result<std::result::Result<Answer, StepOutcome>> {
        let context = ctx.eval_context(None).await?;
        let shown = context.get("vars").and_then(|vars| vars.get(MEMORY_RECORD_VAR));
        if shown.and_then(|shown| shown.get("key")).and_then(Json::as_str) != Some(key) {
            let message = "the request's record changed after the consolidator was shown it";
            return Ok(Err(refusal(ErrorCode::RunState, message)));
        }
        let candidates = ArtifactRef {
            kind: Some(MEMORY_CANDIDATES_KIND.to_owned()),
            required: true,
            ..ArtifactRef::default()
        };
        let answer = ctx.resolve_inputs(&[candidates]).await?.into_iter().next().flatten();
        let missing = || OrreryError::new(ErrorCode::ArtifactMissing, "the consolidator wrote no candidates");
        let artifact = answer.ok_or_else(missing)?.artifact;
        if artifact.produced_by.run_id != ctx.run().id {
            let message = "the candidates were not written by this consolidation";
            return Ok(Err(refusal(ErrorCode::ArtifactInvalid, message)));
        }
        let candidates = artifact.data.get("candidates").cloned();
        Ok(Ok(Answer {
            agent_id: (artifact.produced_by.agent_id).unwrap_or_else(|| MEMORY_CONSOLIDATOR_ROLE.to_owned()),
            // The answer is untrusted output: the run's secrets are redacted before anything is kept.
            candidates: ctx.run().redact_secrets(candidates.unwrap_or_default()),
        }))
    }

    async fn write(
        &self,
        ctx: &Rc<dyn StepContext>,
        source: &MemoryConsolidationSource,
        checked: Record,
        answer: Answer,
    ) -> Result<StepOutcome> {
        let Record {
            program_run_id,
            reader,
            evidence,
            settings,
            place,
            admitted,
        } = checked;
        let run_id = ctx.run().id.clone();
        let items = evidence.evidence.items;
        let check = check_consolidation(
            &answer.candidates,
            &items,
            &reader.entries,
            Some(&ConsolidationReader::writable),
        );
        // Only how many, never why: a reason can carry the model's text, and the daemon log is read
        // by operators outside the record's audience. The reasons are in this run's own output.
        if !check.dropped.is_empty() {
            self.logger.as_ref().unwrap_or_else(|| ctx.logger()).warn(
                "memory consolidation dropped candidates",
                json!({ "runId": run_id, "requestId": evidence.request.id, "dropped": check.dropped.len() }),
            );
        }
        // Under the journal's lock, just before each write: still wanted, by the admitted and the
        // live configuration both (learning not paused), and still for the same place.
        let guard: WriteGuard = {
            let (signal, source) = (ctx.signal().clone(), source.clone());
            let (admitted, place) = (admitted.clone(), place.clone());
            Rc::new(move || {
                if signal.aborted() {
                    return Err(OrreryError::new(
                        ErrorCode::Cancelled,
                        "the consolidation was cancelled",
                    ));
                }
                if (source.settings)(admitted.as_ref()).is_none() {
                    return Err(off("memory consolidation was turned off before the write"));
                }
                if (source.place)(admitted.as_ref()) != place {
                    let message = "memory's place changed before the write";
                    return Err(OrreryError::new(ErrorCode::RunState, message));
                }
                Ok(())
            })
        };
        let dropped = check.dropped.clone();
        let options = ConsolidateOptions {
            agent_id: answer.agent_id,
            consolidation_run_id: run_id.clone(),
            key: evidence.evidence.key,
            append: MemoryAppendOptions {
                guard: Some(guard.clone()),
                ..MemoryAppendOptions::default()
            },
        };
        let memory = &source.memory;
        let written = memory.consolidate(&program_run_id, &place, check, options).await?;
        // Admission (#1403): what the owner's method admits becomes active now; the rest waits for
        // a person. The method is the one the run began with, and still the same at each
        // activation. Admission never fails for a stop partway (learning paused, the method
        // changed): its result says what is active, what waits, and what could not be read back.
        let method = settings.admission;
        let admit_guard: WriteGuard = {
            let (guard, source) = (guard.clone(), source.clone());
            Rc::new(move || {
                guard()?;
                if (source.settings)(admitted.as_ref()).map(|now| now.admission) != Some(method) {
                    return Err(off("memory admission changed before the write"));
                }
                Ok(())
            })
        };
        // The `memory.admitting` gate (#1941): it can only hold a note the method would admit.
        let gates = source.admission_gates.as_ref().and_then(|gates| gates());
        let gate = gates
            .filter(|gates| gates.has(HookEventName::MemoryAdmitting))
            .map(|gates| {
                let clock = ctx.clock().clone();
                let context = MemoryAdmittingContext {
                    run_id: Some(run_id.clone()),
                    now: Rc::new(move || clock.iso_now()),
                    signal: Some(ctx.signal().clone()),
                };
                memory_admitting_gate(gates, context)
            });
        let admission = if written.proposed.is_empty() {
            MemoryAdmissionResult::default()
        } else {
            let context = MemoryAdmissionContext {
                place,
                evidence: items,
                owner: MemoryRecordOwner {
                    person: reader.person.clone(),
                    principal: reader.principal.clone(),
                },
            };
            let options = MemoryAdmitOptions {
                consolidation_run_id: run_id.clone(),
                method,
                gate,
                guard: Some(admit_guard),
            };
            memory.admit(&written.proposed, context, options).await?
        };
        // Promotion (#1404): the ladder's rules after every consolidation, so the core is within
        // its budget once this run ends. Like admission it never fails for a stop partway.
        let options = MemoryPromoteOptions {
            consolidation_run_id: run_id,
            guard: Some(guard),
        };
        let promotion = memory.promote(&reader.person, settings.promotion, options).await?;
        let mut data = written_json(&written);
        let dropped = dropped.iter();
        let dropped: Vec<_> = dropped
            .map(|item| json!({ "index": item.index, "reason": item.reason }))
            .collect();
        data.insert("dropped".to_owned(), Json::Array(dropped));
        data.insert("admission".to_owned(), admission_json(&admission));
        data.insert("promotion".to_owned(), promotion_json(&promotion));
        Ok(StepOutcome::completed_data(data))
    }
}

#[async_trait(?Send)]
impl NodeExecutor for ConsolidateExecutor {
    fn node_type(&self) -> &str {
        "custom:memory-consolidate"
    }
    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        let checked = match record(&*ctx, self.source.as_ref()).await {
            Ok(checked) => checked,
            Err(error) => return Ok(refused(&error)),
        };
        let Some(source) = &self.source else {
            return Ok(refused(&off("memory consolidation is off")));
        };
        let answer = match self.answer(&*ctx, &checked.evidence.evidence.key).await? {
            Ok(answer) => answer,
            Err(outcome) => return Ok(outcome),
        };
        let written = self.write(&ctx, source, checked, answer).await;
        Ok(written.unwrap_or_else(|error| refused(&error)))
    }
}

/// Bind the consolidation nodes in `registry` to `source`; unbound, they refuse to run.
pub fn bind_memory_consolidation(
    registry: &NodeExecutorRegistry,
    source: &MemoryConsolidationSource,
    logger: Option<Rc<dyn Logger>>,
) {
    registry
        .register(memory_evidence_executor(Some(source.clone())))
        .register(memory_consolidate_executor(Some(source.clone()), logger));
}

fn written_json(written: &ConsolidationWritten) -> JsonObject {
    let refused = written.refused.iter();
    let refused: Vec<_> = refused
        .map(|item| json!({ "index": item.index, "reason": item.reason }))
        .collect();
    JsonObject::from_iter([
        ("proposed".to_owned(), json!(written.proposed)),
        ("confirmed".to_owned(), json!(written.confirmed)),
        ("refused".to_owned(), Json::Array(refused)),
        ("replayed".to_owned(), json!(written.replayed)),
    ])
}

/// What a stop partway adds to a result.
fn stopped_json(result: &mut Json, uncertain: &[String], stopped: Option<&str>) {
    if !uncertain.is_empty() {
        result["uncertain"] = json!(uncertain);
    }
    if let Some(stopped) = stopped {
        result["stopped"] = json!(stopped);
    }
}

fn admission_json(admission: &MemoryAdmissionResult) -> Json {
    let waiting = admission.waiting.iter();
    let waiting: Vec<_> = waiting
        .map(|item| json!({ "entryId": item.entry_id, "reason": item.reason }))
        .collect();
    let mut result = json!({ "admitted": admission.admitted, "waiting": waiting });
    stopped_json(&mut result, &admission.uncertain, admission.stopped.as_deref());
    let held = admission.held.iter().map(|held| {
        let mut item = json!({ "entryId": held.entry_id, "gate": held.gate, "failed": held.failed });
        if let Some(failure) = &held.failure {
            item["failure"] = json!(failure);
        }
        item
    });
    if !admission.held.is_empty() {
        result["held"] = held.collect();
    }
    result
}

fn counts_json(counts: &MemoryCounts) -> Json {
    let mut result = json!({ "reads": counts.reads });
    if let Some(last_read) = &counts.last_read {
        result["lastRead"] = json!(last_read);
    }
    result["confirmations"] = json!(counts.confirmations);
    result
}

fn move_json(made: &MemoryPromotionMove) -> Json {
    let mut result = json!({ "kind": made.kind.as_str(), "entryId": made.entry_id });
    if let Some((from, to)) = made.kind.levels() {
        result["from"] = json!(from);
        result["to"] = json!(to);
    }
    result["counts"] = counts_json(&made.counts);
    result["reason"] = json!(made.reason);
    result
}

fn suggestion_json(suggestion: &MemoryPinSuggestion) -> Json {
    json!({
        "entryId": suggestion.entry_id,
        "counts": counts_json(&suggestion.counts),
        "reason": suggestion.reason,
    })
}

fn promotion_json(promotion: &MemoryPromotionResult) -> Json {
    let moved: Vec<_> = promotion.moved.iter().map(move_json).collect();
    let suggestions: Vec<_> = promotion.suggestions.iter().map(suggestion_json).collect();
    let mut result = json!({ "moved": moved, "suggestions": suggestions });
    stopped_json(&mut result, &promotion.uncertain, promotion.stopped.as_deref());
    result
}
