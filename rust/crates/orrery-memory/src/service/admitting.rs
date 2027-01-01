//! Admission (#1403, `memory.admission`): which of a consolidation's proposals become active without
//! a person, and which a `memory.admitting` gate holds (#1941).

use orrery_base::{OrreryError, Result, finish};
use orrery_core::memory::{
    MemoryAdmission, MemoryAdmissionContext, MemoryAdmissionMethodName, memory_admission_method,
};
use orrery_hooks::lifecycle::completion_gates::{MemoryAdmittingEntry, MemoryAdmittingGate, MemoryAdmittingVerdict};
use orrery_js::string;
use orrery_model::{
    MemoryEntry, MemoryEventInput, MemoryEventMemoryActivated, MemoryEventMemoryHeld, MemoryEventPayload, MemoryOrigin,
    MemoryOriginKind,
};
use orrery_store::{MemoryAppendOptions, WriteGuard};

use super::{Kept, MemoryService, watched};

/// A proposal that waits for a person, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryWaiting {
    pub entry_id: String,
    pub reason: String,
}

/// A note a `memory.admitting` gate held, by gate id and fixed codes only (#1941).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryAdmissionHeld {
    pub entry_id: String,
    pub gate: String,
    pub failed: bool,
    pub failure: Option<String>,
}

/// What admission did (#1403): what became active, what waits and why, and whether it stopped.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryAdmissionResult {
    /// Notes the journal holds as made active by this call.
    pub admitted: Vec<String>,
    pub waiting: Vec<MemoryWaiting>,
    /// Notes whose activation was attempted but whose outcome could not be read back.
    pub uncertain: Vec<String>,
    /// Why it stopped before the end, when it did.
    pub stopped: Option<String>,
    /// Notes the method would have admitted that a `memory.admitting` gate held (#1941, incubating
    /// flag `hooks`): each is also in `waiting`.
    pub held: Vec<MemoryAdmissionHeld>,
}

#[derive(Clone)]
pub struct MemoryAdmitOptions {
    /// The consolidation run that admits.
    pub consolidation_run_id: String,
    pub method: MemoryAdmissionMethodName,
    /// Asked for each note the method would admit, just before it is made active. It can only hold
    /// a note.
    pub gate: Option<MemoryAdmittingGate>,
    /// Runs under the journal's lock before each activation.
    pub guard: Option<WriteGuard>,
}

/// A note's waiting reason for a `memory.admitting` hold (#1941): the gate's id and fixed code only.
fn held_reason(gate: &str, failure: Option<&str>) -> String {
    match failure {
        Some(failure) => {
            format!("memory.admitting gate {gate} failed ({failure}), which counts as a hold; a person decides")
        }
        None => format!("held by memory.admitting gate {gate}; a person decides"),
    }
}

impl MemoryAdmissionResult {
    fn wait(&mut self, entry_id: &str, reason: String) {
        self.waiting.push(MemoryWaiting {
            entry_id: entry_id.to_owned(),
            reason,
        });
    }

    fn hold(&mut self, held: MemoryAdmissionHeld) {
        self.wait(&held.entry_id, held_reason(&held.gate, held.failure.as_deref()));
        self.held.push(held);
    }
}

/// What one note's admission came to.
enum Outcome {
    /// It is no longer a proposal here.
    Gone,
    Admitted,
    Waits(String),
    Held(MemoryAdmissionHeld),
}

impl MemoryService {
    /// Admit, by the owner's chosen admission method (#1403, `memory.admission`), the proposals a
    /// consolidation just wrote: each the method admits becomes active, recorded as its policy's
    /// (`origin.kind: policy`) and undoable from the digest; the rest wait for a person. One
    /// activation per note, each under the journal's lock after `options.guard`.
    ///
    /// It never fails for a stop partway (a pause, a change of method, consolidation turned off, a
    /// failed write): it returns what is known. `admitted` holds only activations the journal
    /// confirms; `stopped` says why it stopped; the rest are in `waiting`. A write that failed in a
    /// way that leaves its outcome unknown is re-read from the journal, and only when that read fails
    /// too is the note reported in `uncertain`. A proposal that is no longer one (a person acted
    /// first) is left alone.
    ///
    /// A proposal the journal holds as held (#1941, a `memory.held` record) waits for a person
    /// whatever the method says and whether or not a gate is given: the hold is a fact of the note,
    /// and the journal itself refuses any activation of it but a person's.
    ///
    /// With `options.gate` (the `memory.admitting` gate, experimental flag `hooks`), each note the
    /// method would admit, and that is not held already, is asked about just before its activation. A
    /// hold is appended to the journal as `memory.held`, by the gate's id and fixed codes only, before
    /// anything else is admitted; a hold that cannot be written stops admission, so no later note is
    /// admitted past it. The gate is never asked about a note the method does not admit: it can only
    /// say no.
    pub async fn admit(
        &self,
        proposed: &[String],
        context: MemoryAdmissionContext,
        options: MemoryAdmitOptions,
    ) -> Result<MemoryAdmissionResult> {
        self.open()?;
        let (this, proposed) = (self.clone(), proposed.to_vec());
        Ok(finish(async move { this.do_admit(proposed, context, options).await }).await)
    }

    async fn do_admit(
        &self,
        proposed: Vec<String>,
        context: MemoryAdmissionContext,
        options: MemoryAdmitOptions,
    ) -> MemoryAdmissionResult {
        let mut result = MemoryAdmissionResult::default();
        let mut proposed = proposed.into_iter();
        while let Some(entry_id) = proposed.next() {
            let (guard, refused_by_guard) = watched(options.guard.clone());
            let error = match self.admit_one(&entry_id, &context, &options, guard).await {
                Ok(outcome) => {
                    match outcome {
                        Outcome::Gone => {}
                        Outcome::Admitted => result.admitted.push(entry_id),
                        Outcome::Waits(reason) => result.wait(&entry_id, reason),
                        Outcome::Held(held) => result.hold(held),
                    }
                    continue;
                }
                Err(error) => error,
            };
            let stopped = error.message().to_owned();
            let reason = format!("admission stopped: {stopped}");
            // Refused before the write: nothing was written. Otherwise ask the journal what it holds.
            if refused_by_guard.get() {
                result.wait(&entry_id, reason.clone());
            } else {
                match self.journal_events(Kept::Workspace).await {
                    Ok(events) => {
                        let written = events.iter().any(|event| {
                            matches!(&event.payload,
                                MemoryEventPayload::MemoryActivated(activated) if activated.entry_id == entry_id)
                                && event.origin.kind == MemoryOriginKind::Policy
                                && event.origin.run_id.as_ref() == Some(&options.consolidation_run_id)
                        });
                        if written {
                            result.admitted.push(entry_id);
                        } else {
                            result.wait(&entry_id, reason.clone());
                        }
                    }
                    Err(_) => result.uncertain.push(entry_id),
                }
            }
            for rest in proposed {
                result.wait(&rest, reason.clone());
            }
            result.stopped = Some(stopped);
            return result;
        }
        result
    }

    async fn admit_one(
        &self,
        entry_id: &str,
        context: &MemoryAdmissionContext,
        options: &MemoryAdmitOptions,
        guard: Option<WriteGuard>,
    ) -> Result<Outcome> {
        let state = self.journal_state(Kept::Workspace).await?;
        let Some(entry) = state.entries.get(entry_id) else {
            return Ok(Outcome::Gone);
        };
        // Held before (#1941): a person's, whatever the method says or is wired now. Not asked again.
        if let Some(prior) = state.held.get(entry_id) {
            return Ok(Outcome::Held(MemoryAdmissionHeld {
                entry_id: entry_id.to_owned(),
                gate: prior.gate.clone(),
                failed: prior.failed,
                failure: prior.failure.clone(),
            }));
        }
        let method = memory_admission_method(options.method);
        let policy = match (method.decide(entry, context).await, method.policy()) {
            (MemoryAdmission::Wait { reason }, _) => return Ok(Outcome::Waits(reason)),
            (MemoryAdmission::Admit, None) => return Ok(Outcome::Waits("the method names no policy".to_owned())),
            (MemoryAdmission::Admit, Some(policy)) => policy.to_owned(),
        };
        if let Some(gate) = &options.gate
            && let Some(held) = self.admitting_hold(entry, gate, &options.consolidation_run_id).await?
        {
            return Ok(Outcome::Held(held));
        }
        let input = MemoryEventInput {
            origin: MemoryOrigin {
                policy: Some(policy),
                run_id: Some(options.consolidation_run_id.clone()),
                ..MemoryOrigin::new(MemoryOriginKind::Policy)
            },
            payload: MemoryEventMemoryActivated {
                entry_id: entry_id.to_owned(),
            }
            .into(),
        };
        let append = MemoryAppendOptions {
            secrets: Vec::new(),
            guard,
        };
        self.append(Kept::Workspace, input, append, vec![entry.owner.clone()])
            .await?;
        Ok(Outcome::Admitted)
    }

    /// Whether the `memory.admitting` gate holds `entry` (#1941), and the hold, appended to the
    /// journal as `memory.held`. A gate that fails holds. A hold that cannot be written is an error,
    /// which stops admission.
    async fn admitting_hold(
        &self,
        entry: &MemoryEntry,
        gate: &MemoryAdmittingGate,
        run_id: &str,
    ) -> Result<Option<MemoryAdmissionHeld>> {
        let asked = MemoryAdmittingEntry {
            id: entry.id.clone(),
            kind: entry.kind.as_str().to_owned(),
            owner: entry.owner.kind().to_owned(),
            place: entry.place.kind().to_owned(),
            level: entry.level.as_str().to_owned(),
            text: entry.text.clone(),
        };
        let (gate, failed, failure) = match gate(asked).await {
            MemoryAdmittingVerdict::Admit => return Ok(None),
            MemoryAdmittingVerdict::Hold { gate, failed, failure } => (gate, failed, failure),
        };
        let gate = match string::slice(&gate, 0, Some(64)) {
            gate if gate.is_empty() => "(unknown)".to_owned(),
            gate => gate,
        };
        let failure = failure.filter(|failure| !failure.is_empty());
        let failure = failure.map(|failure| string::slice(&failure, 0, Some(64)));
        let mut hold = MemoryEventMemoryHeld::new(entry.id.clone(), gate.clone(), failed);
        hold.failure = failure.clone();
        let input = MemoryEventInput {
            origin: MemoryOrigin {
                run_id: Some(run_id.to_owned()),
                ..MemoryOrigin::new(MemoryOriginKind::System)
            },
            payload: hold.into(),
        };
        let appended = self
            .append(
                Kept::Workspace,
                input,
                MemoryAppendOptions::default(),
                vec![entry.owner.clone()],
            )
            .await;
        if appended.is_err() {
            // The journal did not take the hold (#1941): admission stops there.
            return Err(OrreryError::plain(format!(
                "the hold of {} by memory.admitting gate {gate} could not be recorded; admission stopped",
                entry.id
            )));
        }
        Ok(Some(MemoryAdmissionHeld {
            entry_id: entry.id.clone(),
            gate,
            failed,
            failure,
        }))
    }
}
