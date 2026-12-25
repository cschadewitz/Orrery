//! Admission (#1403, experimental flag `project-memory`; ADR 0012): whether a checked proposal may
//! become active without a person. The owner chooses how, with `memory.admission`; each choice is
//! a method here, so another (a judge, say) is one more arm of `memory_admission_method`:
//!
//! - `ask` (the default): never. Every learned note waits for a person to accept or reject it.
//! - `auto`: only the narrowest note that its owner said, as it is worded, in two different actions.
//!   Pure and deterministic, so the rule a person reads in the docs is the rule applied, and a model
//!   cannot argue with it. Every rule must hold; the first that fails is the reason it waits:
//!   - it is a proposal, `inferred` (learned, not said), and an L1 note;
//!   - it is narrowest on both axes: the note of the person the record was learned for (`user`),
//!     private, at the narrowest place there is where it was learned (the repository when memory
//!     knows one, else the workspace);
//!   - it changes nothing else: it names no note it would replace, copies none, supersedes none;
//!   - it is not about a person (`kind: person`);
//!   - it rests on at least two different actions of its owner in the record: each in the record
//!     exactly once, a person's (`origin: person`) with the verified actor of the run that works for
//!     the owner (another person's action is never assigned to the owner), and what they typed in it
//!     is the note's text itself, whole: only case, spacing and a final full stop may differ. Nothing
//!     is stripped to make it match, so a question ("…?"), a negation ("No. …"), a quotation they
//!     mentioned ("The README said "…"") or a sentence with a qualifier or condition is not the note
//!     and waits. A choice among a workflow's options with no words of their own holds none.
//!
//!   Text that came from tool output, a repository file or a web page is an agent's, Orrery's or
//!   outside words, never a person's, so under any method it can only ever make a proposal.
//!
//! Reaching the pinned core, leaving memory and changing owner are never admission's: they need a
//! person whatever a method says.

use std::collections::HashSet;
use std::rc::Rc;

use async_trait::async_trait;

use super::brief::one_line;
use super::{
    MemoryAdmissionMethodName, MemoryEntry, MemoryEvidence, MemoryEvidenceOrigin, MemoryKind, MemoryLevel, MemoryOwner,
    MemoryPlace, MemoryPlaceProject, MemoryPlaceRepo, MemorySessionPlace, MemorySourceKind, MemoryStatus, MemoryTrust,
    MemoryVisibility, same_place,
};

/// The `auto` method's policy name, recorded on every admission it makes (`origin.policy`).
pub const MEMORY_ADMISSION_POLICY: &str = "admission-v1";

/// At least this many different actions of the owner, for `auto` to admit a note.
pub const MEMORY_ADMISSION_MIN_SOURCES: usize = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemoryAdmission {
    Admit,
    Wait { reason: String },
}

/// Whom a record was learned for: the person, and the verified principal of the run that works
/// for them. A person's event names its principal; the request names the person it was made for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryRecordOwner {
    pub person: String,
    pub principal: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryAdmissionContext {
    /// Where the proposal was learned: its narrowest place is the repo when there is one.
    pub place: MemorySessionPlace,
    /// The record it was learned from, as consolidation was shown it: who said what, verified.
    pub evidence: Vec<MemoryEvidence>,
    pub owner: MemoryRecordOwner,
}

/// One way of deciding admission. A method that admits names the policy its admissions record.
#[async_trait(?Send)]
pub trait MemoryAdmissionMethod {
    /// Recorded as `origin.policy` on each admission; absent for a method that never admits.
    fn policy(&self) -> Option<&str> {
        None
    }
    async fn decide(&self, entry: &MemoryEntry, context: &MemoryAdmissionContext) -> MemoryAdmission;
}

/// The narrowest place a note learned at `place` can be kept.
pub fn narrowest_place(place: &MemorySessionPlace) -> MemoryPlace {
    match &place.repo {
        Some(repo) => MemoryPlace::Repo(MemoryPlaceRepo { repo: repo.clone() }),
        None => MemoryPlace::Project(MemoryPlaceProject {
            workspace: place.workspace.clone(),
        }),
    }
}

/// Text as compared: case and spacing aside, and one final full stop. Nothing else is removed.
fn as_typed(text: &str) -> String {
    let line = one_line(text);
    orrery_js::string::trim_end(line.strip_suffix('.').unwrap_or(&line)).to_lowercase()
}

/// The `auto` method's rules: whether `entry` may become active without a person, and if not, why.
pub fn memory_admission(entry: &MemoryEntry, context: &MemoryAdmissionContext) -> MemoryAdmission {
    match why_it_waits(entry, context) {
        None => MemoryAdmission::Admit,
        Some(reason) => MemoryAdmission::Wait { reason },
    }
}

fn why_it_waits(entry: &MemoryEntry, context: &MemoryAdmissionContext) -> Option<String> {
    if entry.status != MemoryStatus::Proposed {
        return Some(format!("it is {}, not a proposal", entry.status));
    }
    if entry.trust != MemoryTrust::Inferred {
        return Some(format!("its trust is {}; only inferred notes are admitted", entry.trust));
    }
    if entry.level != MemoryLevel::L1 {
        return Some(format!("it is at {}; only an L1 note is admitted", entry.level));
    }
    let MemoryOwner::User(owner) = &entry.owner else {
        return Some("it is shared; only one person's own note is admitted".into());
    };
    if owner.principal != context.owner.person {
        return Some("it is not the note of the person its record was learned for".into());
    }
    if entry.visibility != MemoryVisibility::Private {
        return Some("it is shareable; only a private note is admitted".into());
    }
    if !same_place(&entry.place, &narrowest_place(&context.place)) {
        return Some("it is kept wider than the narrowest place it was learned at".into());
    }
    if let Some(replaces) = &entry.replaces {
        return Some(format!("it would replace {replaces}; a person decides that"));
    }
    if entry.copy_of.is_some() || !entry.supersedes.is_empty() {
        return Some("it changes another note; a person decides that".into());
    }
    if entry.kind == MemoryKind::Person {
        return Some("it is about a person; a person reviews those".into());
    }

    let note = as_typed(&entry.text);
    let mut actions = HashSet::new();
    for source in &entry.sources {
        let r#ref = &source.r#ref;
        let mut found = context.evidence.iter().filter(|item| item.id == *r#ref);
        let Some(item) = found.next() else {
            return Some(format!("source {ref} is not in the record it was learned from"));
        };
        if found.next().is_some() {
            return Some(format!("source {ref} is in the record more than once"));
        }
        if item.origin != MemoryEvidenceOrigin::Person {
            return Some(format!("source {ref} is {}'s words, not a person's", item.origin));
        }
        let of_request = item.kind == "request";
        let owner = if of_request {
            &context.owner.person
        } else {
            &context.owner.principal
        };
        match &item.actor {
            Some(actor) if actor == owner => {}
            None => return Some(format!("source {ref} names no verified person")),
            Some(_) => return Some(format!("source {ref} is another person's action, not the note's owner's")),
        }
        if (source.kind == MemorySourceKind::Request) != of_request {
            return Some(format!("source {ref} is cited as {}, but it is {}", source.kind, item.kind));
        }
        if orrery_js::string::trim(&item.text).is_empty() {
            return Some(format!("source {ref} holds no words the person typed"));
        }
        if as_typed(&item.text) != note {
            return Some(format!(
                "what the person typed in {ref} is not the note as worded; a person weighs the difference"
            ));
        }
        actions.insert(&item.id);
    }
    if actions.len() < MEMORY_ADMISSION_MIN_SOURCES {
        let s = if actions.len() == 1 { "" } else { "s" };
        return Some(format!(
            "it rests on {} action{s} of its owner; it needs {MEMORY_ADMISSION_MIN_SOURCES}",
            actions.len()
        ));
    }
    None
}

struct Ask;

#[async_trait(?Send)]
impl MemoryAdmissionMethod for Ask {
    async fn decide(&self, _: &MemoryEntry, _: &MemoryAdmissionContext) -> MemoryAdmission {
        MemoryAdmission::Wait {
            reason: "admission is set to ask: a person accepts every learned note".into(),
        }
    }
}

struct Auto;

#[async_trait(?Send)]
impl MemoryAdmissionMethod for Auto {
    fn policy(&self) -> Option<&str> {
        Some(MEMORY_ADMISSION_POLICY)
    }
    async fn decide(&self, entry: &MemoryEntry, context: &MemoryAdmissionContext) -> MemoryAdmission {
        memory_admission(entry, context)
    }
}

/// The admission methods an owner may choose (`memory.admission`), exactly one per value the
/// configuration accepts. To offer another, add its value there and its method here.
pub fn memory_admission_method(name: MemoryAdmissionMethodName) -> Rc<dyn MemoryAdmissionMethod> {
    match name {
        MemoryAdmissionMethodName::Ask => Rc::new(Ask),
        MemoryAdmissionMethodName::Auto => Rc::new(Auto),
    }
}
