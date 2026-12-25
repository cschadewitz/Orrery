//! Consolidation (#1402, experimental flag `project-memory`; ADR 0012): turning what happened in a
//! request into proposed notes, with every proposal checked against the record before it is kept.
//!
//! Two pure halves, both deterministic:
//!
//! - `memory_evidence` reads a request's record (the request itself and the events of its runs)
//!   into the bounded evidence a consolidator is shown: what people answered and wrote, what
//!   agents marked, which steps failed, which decisions and artifacts were made or refused. Each
//!   item keeps the id it can be cited by and says whose words it holds (`origin`). Agent
//!   transcripts and tool output are not evidence: they hold repository and web text anyone can
//!   plant.
//! - `check_consolidation` checks what the consolidator answered. The consolidator reads tool
//!   output and repository text, so it can be steered; this check cannot. A candidate is kept only
//!   when every event it cites is in the evidence it was shown, is of the kind it claims, and
//!   every quote it gives appears verbatim in that event's own words. So a statement planted in a
//!   repository file cannot be passed off as something a person said: no person's event holds it.
//!   A kept candidate is reconciled with the notes the reader already has: one that repeats an
//!   active note confirms it and adds nothing, and one that repeats any other note is dropped.
//!
//! What survives is still only a proposal: `MemoryService::consolidate` writes it as one, and
//! whether it becomes active is the admission policy's (#1403).

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use orrery_base::Json;
use orrery_js::{regexp, string};
use orrery_model::{
    ConsolidationCandidate, MEMORY_CONSOLIDATION_MAX_CANDIDATES, MEMORY_EVIDENCE_CHARS, MEMORY_EVIDENCE_ITEM_CHARS,
    MEMORY_EVIDENCE_MAX_CHARS, MemoryEntry, MemoryKind, MemorySource, MemorySourceKind, MemoryStatus, OrreryEvent,
    OrreryEventPayload, Request, RequestSource,
};
use serde::{Deserialize, Serialize};

use super::brief::one_line;

orrery_schema::string_enum! {
    /// Whose words an item holds.
    pub enum MemoryEvidenceOrigin {
        /// A person typed them: an answer's note or free text, a review note, a request written by
        /// hand.
        Person = "person",
        /// An agent: a mark, a question it asked.
        Agent = "agent",
        /// Text from elsewhere: a request taken from an issue or another tool.
        External = "external",
        /// Orrery or a workflow: a failure, a decision, a refusal, a gate's question.
        System = "system",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEvidence {
    /// What it is cited by: the event's id, or the request's for the request itself.
    pub id: String,
    /// The event's type, or `request`.
    pub kind: String,
    pub origin: MemoryEvidenceOrigin,
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// The principal who answered or reviewed, for a person's event that records one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// The item's own words, verbatim, at most `MEMORY_EVIDENCE_ITEM_CHARS`. Quotes are checked
    /// against this alone.
    pub text: String,
    /// What it was about (the question answered, the choice made), never quotable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryEvidenceResult {
    /// Oldest first.
    pub items: Vec<MemoryEvidence>,
    /// Items left out over the size bound.
    pub omitted: i64,
    /// The request and every item of its record, bound or not, as one stable string: the same
    /// record gives the same key, and any new event gives another (#1402: a journal takes a key
    /// once).
    pub key: String,
}

/// A request's record.
#[derive(Clone, Copy, Default)]
pub struct MemoryRecord<'a> {
    pub request: Option<&'a Request>,
    /// The person the request's run works for, from its sealed actor. `None`: nobody verified.
    pub request_by: Option<&'a str>,
    pub events: &'a [OrreryEvent],
}

fn cut(text: &str, max: i64) -> String {
    string::slice(text, 0, Some(max as isize)).to_string()
}

fn clip(text: &str) -> String {
    cut(text, MEMORY_EVIDENCE_ITEM_CHARS)
}

fn size(item: &MemoryEvidence) -> i64 {
    (string::len(&item.text) + item.context.as_deref().map_or(0, string::len) + 64) as i64
}

fn chronological(a: &MemoryEvidence, b: &MemoryEvidence) -> Ordering {
    string::compare(&a.at, &b.at).then_with(|| string::compare(&a.id, &b.id))
}

/// The evidence of a request: `request` (its title and body: a person's words only when it was
/// written by hand in Orrery and `request_by` names the verified person who started its run) and
/// `events`, the events of its runs (any order; other types are ignored). Bounded by `max_chars`
/// (`MEMORY_EVIDENCE_CHARS` by default): a person's words are kept first, then agents', then the
/// rest, each oldest first, and what does not fit is counted in `omitted`.
pub fn memory_evidence(record: &MemoryRecord<'_>, max_chars: Option<i64>) -> MemoryEvidenceResult {
    let max_chars = max_chars
        .unwrap_or(MEMORY_EVIDENCE_CHARS)
        .min(MEMORY_EVIDENCE_MAX_CHARS);
    let mut all = Vec::new();
    if let Some(request) = record.request {
        let by = (record.request_by).filter(|_| matches!(request.source, RequestSource::Manual(_)));
        all.push(MemoryEvidence {
            id: request.id.clone(),
            kind: "request".to_owned(),
            origin: if by.is_some() {
                MemoryEvidenceOrigin::Person
            } else {
                MemoryEvidenceOrigin::External
            },
            at: request.created_at.clone(),
            run_id: None,
            actor: by.map(str::to_owned),
            text: clip(string::trim(&format!("{}\n\n{}", request.title, request.body))),
            context: None,
        });
    }
    let mut questions = Questions::new();
    for event in record.events {
        if let OrreryEventPayload::HumanRequested(asked) = &event.payload {
            questions.insert((&event.run_id, &asked.request_id), asked);
        }
    }
    all.extend(record.events.iter().filter_map(|event| evidence_of(event, &questions)));

    let mut named: Vec<String> = all.iter().map(|item| format!("{}\0{}", item.kind, item.id)).collect();
    named.sort_by(|a, b| string::compare(a, b));
    let count = all.len();
    let key = format!(
        "{}:{count}:{:016x}",
        record.request.map_or("-", |request| &request.id),
        digest(&named.join("\n"))
    );

    // `MemoryEvidenceOrigin` is in the order the words are kept in.
    all.sort_by(|a, b| a.origin.cmp(&b.origin).then_with(|| chronological(a, b)));
    let mut used = 0;
    all.retain(|item| {
        let size = size(item);
        let fits = used + size <= max_chars;
        if fits {
            used += size;
        }
        fits
    });
    all.sort_by(chronological);
    MemoryEvidenceResult {
        omitted: (count - all.len()) as i64,
        items: all,
        key,
    }
}

/// A 64-bit FNV-1a digest of `text`: stable everywhere.
fn digest(text: &str) -> u64 {
    (text.bytes()).fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The questions asked, by run and request.
type Questions<'a> = HashMap<(&'a String, &'a String), &'a orrery_model::HumanRequested>;

/// What `parts` hold, one on each line. An empty part is left out.
fn lines<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    let parts: Vec<&str> = parts.into_iter().filter(|part| !part.is_empty()).collect();
    parts.join("\n")
}

fn evidence_of(event: &OrreryEvent, questions: &Questions<'_>) -> Option<MemoryEvidence> {
    let item = |origin: MemoryEvidenceOrigin, text: String, context: Option<String>| MemoryEvidence {
        id: event.id.clone(),
        kind: event.event_type().as_str().to_owned(),
        origin,
        at: event.at.clone(),
        run_id: Some(event.run_id.clone()),
        actor: None,
        text,
        context,
    };
    let system = |text: String, context: Option<String>| item(MemoryEvidenceOrigin::System, text, context);
    Some(match &event.payload {
        OrreryEventPayload::HumanAnswered(answered) => {
            let asked = questions.get(&(&event.run_id, &answered.request_id));
            let options = asked.map_or(&[][..], |asked| &asked.options);
            let note = answered.note.as_deref().unwrap_or("");
            // With options the answer is a choice the workflow wrote; without, it is the person's
            // text.
            let typed = if options.is_empty() {
                lines([answered.answer.as_str(), note])
            } else {
                note.to_owned()
            };
            let mut context = Vec::new();
            if let Some(asked) = asked {
                context.push(format!("Asked: {}", cut(&asked.question, 300)));
            }
            if !options.is_empty() {
                let chosen = options.iter().find(|option| option.id == answered.answer);
                let chosen = chosen.map_or(&answered.answer, |option| &option.label);
                context.push(format!("Chose: {}", cut(chosen, 100)));
            }
            // A person's words only with a verified actor and the question it answers: an
            // unattended default or a legacy answer records neither, and its text is context, never
            // quotable.
            match (&answered.actor, asked) {
                (Some(actor), Some(_)) => MemoryEvidence {
                    actor: Some(actor.principal_id.clone()),
                    ..item(MemoryEvidenceOrigin::Person, clip(&typed), Some(context.join("\n")))
                },
                _ => {
                    context.push(if typed.is_empty() {
                        "Answered, by no verified person".to_owned()
                    } else {
                        format!("Answered, by no verified person: {typed}")
                    });
                    system(String::new(), Some(clip(&context.join("\n"))))
                }
            }
        }
        OrreryEventPayload::StepEffectReviewed(reviewed) => {
            let decision = reviewed.decision;
            let note = reviewed.note.as_deref().unwrap_or("");
            match &reviewed.actor {
                Some(actor) => MemoryEvidence {
                    actor: Some(actor.principal_id.clone()),
                    ..item(
                        MemoryEvidenceOrigin::Person,
                        clip(note),
                        Some(format!("Reviewed a step's effect: {decision}")),
                    )
                },
                None => {
                    let note = if note.is_empty() {
                        String::new()
                    } else {
                        format!(": {note}")
                    };
                    let context = format!("Reviewed a step's effect, by no verified person: {decision}{note}");
                    system(String::new(), Some(clip(&context)))
                }
            }
        }
        OrreryEventPayload::HumanRequested(asked) => item(
            if asked.agent.is_some() {
                MemoryEvidenceOrigin::Agent
            } else {
                MemoryEvidenceOrigin::System
            },
            clip(&asked.question),
            Some(format!("Asked a person ({})", asked.kind)),
        ),
        OrreryEventPayload::AgentMemoryMarked(marked) => {
            let text = lines([marked.label.as_str(), marked.line.as_deref().unwrap_or("")]);
            item(MemoryEvidenceOrigin::Agent, clip(&text), None)
        }
        OrreryEventPayload::StepFailed(failed) => system(
            clip(&format!("{}: {}", failed.error.code, failed.error.message)),
            failed.will_retry.then(|| "retried".to_owned()),
        ),
        OrreryEventPayload::DecisionResolved(resolved) => system(
            clip(&format!("chose {}", resolved.choice)),
            Some(format!("Decided by {}", cut(&resolved.source, 100))),
        ),
        OrreryEventPayload::ArtifactRejected(rejected) => system(
            clip(&rejected.reason),
            Some(format!("Refused the {} deliverable", cut(&rejected.kind, 100))),
        ),
        OrreryEventPayload::PlanSignalsRejected(rejected) => system(
            clip(&rejected.issues.join("\n")),
            Some("Refused plan signals".to_owned()),
        ),
        _ => return None,
    })
}

orrery_schema::string_enum! {
    /// What a kept candidate writes: a new note, or a proposed replacement for one.
    pub enum CheckedNoteAction {
        Add = "add",
        Update = "update",
        Supersede = "supersede",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedNote {
    pub action: CheckedNoteAction,
    pub index: i64,
    pub kind: MemoryKind,
    pub text: String,
    pub why: Option<String>,
    pub topic: Option<String>,
    /// The note it would replace, for `update` and `supersede`.
    pub entry: Option<String>,
    pub sources: Vec<MemorySource>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedConfirmation {
    pub index: i64,
    pub entry: String,
    pub sources: Vec<MemorySource>,
}

/// A candidate that checked out, with its citations made into sources.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckedCandidate {
    Note(CheckedNote),
    Confirm(CheckedConfirmation),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DroppedCandidate {
    pub index: i64,
    pub reason: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConsolidationCheck {
    pub kept: Vec<CheckedCandidate>,
    pub dropped: Vec<DroppedCandidate>,
}

/// Two notes say the same when their words do, whatever the case, spacing and punctuation.
fn same_words(text: &str) -> String {
    let text = text.to_lowercase();
    let words = regexp!(r"[\p{L}\p{N}]+", "gu").match_all(&text);
    let words: Vec<&str> = words.iter().map(|word| word.text()).collect();
    words.join(" ")
}

/// Check a consolidator's `candidates` (its answer, untrusted) against the `evidence` it was shown
/// and the `entries` its reader may see (any status). Every candidate is either kept, possibly
/// reconciled into a `confirm`, or dropped with the reason.
///
/// `writable` says whether an entry is kept in the journal the consolidation writes to, so it may be
/// replaced or confirmed there (#1402: one consolidation is one write to one journal). `None`: every
/// entry is. A repeat of an entry kept elsewhere adds nothing and confirms nothing.
pub fn check_consolidation(
    candidates: &Json,
    evidence: &[MemoryEvidence],
    entries: &[MemoryEntry],
    writable: Option<&dyn Fn(&MemoryEntry) -> bool>,
) -> ConsolidationCheck {
    let Json::Array(candidates) = candidates else {
        let reason = "the answer holds no list of candidates".to_owned();
        return ConsolidationCheck {
            kept: Vec::new(),
            dropped: vec![DroppedCandidate { index: 0, reason }],
        };
    };
    let live: Vec<_> = (entries.iter())
        .filter(|entry| entry.status != MemoryStatus::Superseded)
        .map(|entry| (entry, same_words(&entry.text)))
        .collect();
    let mut check = Check {
        evidence: evidence.iter().map(|item| (item.id.as_str(), item)).collect(),
        by_id: live.iter().map(|(entry, _)| (entry.id.as_str(), *entry)).collect(),
        live,
        writable,
        said: HashMap::new(),
        confirmed: HashMap::new(),
    };
    let mut checked = ConsolidationCheck::default();
    for (index, raw) in (0..).zip(candidates) {
        match check.candidate(index, raw) {
            Ok(kept) => checked.kept.push(kept),
            Err(reason) => checked.dropped.push(DroppedCandidate { index, reason }),
        }
    }
    checked
}

struct Check<'a> {
    evidence: HashMap<&'a str, &'a MemoryEvidence>,
    /// The entries a candidate may name or repeat, each with its words.
    live: Vec<(&'a MemoryEntry, String)>,
    by_id: HashMap<&'a str, &'a MemoryEntry>,
    writable: Option<&'a dyn Fn(&MemoryEntry) -> bool>,
    /// The words of each note kept so far, with its candidate.
    said: HashMap<String, i64>,
    /// Each entry confirmed so far, with its candidate.
    confirmed: HashMap<&'a str, i64>,
}

/// Why a candidate is dropped.
type Dropped = String;

impl<'a> Check<'a> {
    fn candidate(&mut self, index: i64, raw: &Json) -> Result<CheckedCandidate, Dropped> {
        if index >= MEMORY_CONSOLIDATION_MAX_CANDIDATES {
            return Err(format!(
                "over the limit of {MEMORY_CONSOLIDATION_MAX_CANDIDATES} candidates"
            ));
        }
        let candidate = candidate::parse(raw).map_err(|issue| format!("malformed: {issue}"))?;
        let sources = self.sources(&candidate)?;
        let (action, named, kind, text, why, topic) = match candidate {
            ConsolidationCandidate::Confirm(confirm) => {
                let target = self.named(&confirm.entry)?;
                return self.confirm(index, target, "confirms", sources);
            }
            ConsolidationCandidate::Add(add) => (CheckedNoteAction::Add, None, add.kind, add.text, add.why, add.topic),
            ConsolidationCandidate::Update(update) => (
                CheckedNoteAction::Update,
                Some(update.entry),
                update.kind,
                update.text,
                update.why,
                update.topic,
            ),
            ConsolidationCandidate::Supersede(supersede) => (
                CheckedNoteAction::Supersede,
                Some(supersede.entry),
                supersede.kind,
                supersede.text,
                supersede.why,
                supersede.topic,
            ),
        };
        let words = same_words(&text);
        let target = named.map(|entry| self.named(&entry)).transpose()?;
        if let Some(target) = target {
            let id = &target.id;
            if !matches!(target.status, MemoryStatus::Active | MemoryStatus::Stale) {
                return Err(format!("would replace {id}, which is {}", target.status));
            }
            if !self.writes(target) {
                return Err(format!(
                    "would replace {id}, which is kept where this consolidation does not write"
                ));
            }
            if same_words(&target.text) == words {
                return self.confirm(index, target, "repeats", sources);
            }
        }
        // Reconcile before adding: the same words as a note the reader has confirm it, or add
        // nothing.
        let duplicate = (self.live.iter())
            .find(|(entry, said)| target.is_none_or(|target| entry.id != target.id) && *said == words);
        if let Some((duplicate, _)) = duplicate {
            let duplicate = *duplicate;
            if duplicate.status == MemoryStatus::Active {
                return self.confirm(index, duplicate, "repeats", sources);
            }
            return Err(format!("repeats {}, which is {}", duplicate.id, duplicate.status));
        }
        if let Some(repeated) = self.said.get(&words) {
            return Err(format!("repeats candidate {repeated}"));
        }
        self.said.insert(words, index);
        Ok(CheckedCandidate::Note(CheckedNote {
            action,
            index,
            kind,
            text,
            why,
            topic,
            entry: target.map(|target| target.id.clone()),
            sources,
        }))
    }

    /// Each citation as a source, once it holds against the record.
    fn sources(&self, candidate: &ConsolidationCandidate) -> Result<Vec<MemorySource>, Dropped> {
        let mut cited = HashSet::new();
        let mut sources = Vec::new();
        for citation in candidate.citations() {
            let event = &citation.event;
            if !cited.insert(event) {
                return Err(format!("cites {event} twice"));
            }
            let Some(item) = self.evidence.get(event.as_str()) else {
                return Err(format!("cites {event}, which is not in the record it was shown"));
            };
            if item.kind != citation.kind {
                return Err(format!("cites {event} as {}, but it is {}", citation.kind, item.kind));
            }
            let quote = citation.quote.as_deref().map(one_line);
            if let Some(quote) = &quote
                && !one_line(&item.text).contains(quote)
            {
                return Err(format!("quotes words that are not in {event}"));
            }
            sources.push(MemorySource {
                kind: if item.kind == "request" {
                    MemorySourceKind::Request
                } else {
                    MemorySourceKind::Event
                },
                r#ref: item.id.clone(),
                quote,
                at: Some(item.at.clone()),
            });
        }
        Ok(sources)
    }

    fn named(&self, id: &str) -> Result<&'a MemoryEntry, Dropped> {
        let entry = self.by_id.get(id).copied();
        entry.ok_or_else(|| format!("names {id}, which is not a note its reader has"))
    }

    fn writes(&self, entry: &MemoryEntry) -> bool {
        self.writable.is_none_or(|writable| writable(entry))
    }

    fn confirm(
        &mut self,
        index: i64,
        entry: &'a MemoryEntry,
        why: &str,
        sources: Vec<MemorySource>,
    ) -> Result<CheckedCandidate, Dropped> {
        let id = &entry.id;
        if entry.status != MemoryStatus::Active {
            return Err(format!("{why} {id}, which is {}", entry.status));
        }
        if !self.writes(entry) {
            return Err(format!(
                "{why} {id}, which is kept where this consolidation does not write"
            ));
        }
        if let Some(first) = self.confirmed.get(id.as_str()) {
            return Err(format!("confirms {id} again, as candidate {first} did"));
        }
        self.confirmed.insert(id, index);
        Ok(CheckedCandidate::Confirm(CheckedConfirmation {
            index,
            entry: id.clone(),
            sources,
        }))
    }
}

/// `ConsolidationCandidateSchema.safeParse`, with the first issue as text.
/// STAND-IN until SCHEMA generates the validators.
mod candidate {
    use orrery_base::Json;
    use orrery_js::{regexp, string};
    use orrery_model::{ConsolidationCandidate, MemoryKind};
    use serde_json::{Map, Value};

    type Issue = String;

    fn kind_of(value: Option<&Value>) -> &'static str {
        match value {
            None => "undefined",
            Some(Value::Null) => "null",
            Some(Value::Bool(_)) => "boolean",
            Some(Value::Number(_)) => "number",
            Some(Value::String(_)) => "string",
            Some(Value::Array(_)) => "array",
            Some(Value::Object(_)) => "object",
        }
    }

    fn at(path: &str, message: impl std::fmt::Display) -> Issue {
        format!("{}: {message}", if path.is_empty() { "candidate" } else { path })
    }

    fn wrong(path: &str, expected: &str, value: Option<&Value>) -> Issue {
        at(
            path,
            format!("Invalid input: expected {expected}, received {}", kind_of(value)),
        )
    }

    fn text(path: &str, value: Option<&Value>, trim: bool, max: usize) -> Result<String, Issue> {
        let Some(Value::String(text)) = value else {
            return Err(wrong(path, "string", value));
        };
        let text = if trim { string::trim(text) } else { text };
        let count = text.chars().count();
        if count < 1 {
            return Err(at(path, "Too small: expected string to have >=1 characters"));
        }
        if count > max {
            return Err(at(path, format!("Too big: expected string to have <={max} characters")));
        }
        Ok(text.to_owned())
    }

    fn unknown(path: &str, object: &Map<String, Value>, keys: &[&str]) -> Result<(), Issue> {
        let extra: Vec<String> = (object.keys().filter(|key| !keys.contains(&key.as_str())))
            .map(|key| format!("\"{key}\""))
            .collect();
        match extra.len() {
            0 => Ok(()),
            1 => Err(at(path, format!("Unrecognized key: {}", extra[0]))),
            _ => Err(at(path, format!("Unrecognized keys: {}", extra.join(", ")))),
        }
    }

    fn citations(value: Option<&Value>) -> Result<(), Issue> {
        let Some(Value::Array(citations)) = value else {
            return Err(wrong("citations", "array", value));
        };
        for (index, citation) in citations.iter().enumerate() {
            let path = format!("citations.{index}");
            let Value::Object(object) = citation else {
                return Err(wrong(&path, "object", Some(citation)));
            };
            text(&format!("{path}.event"), object.get("event"), false, 128)?;
            text(&format!("{path}.kind"), object.get("kind"), false, 64)?;
            if let Some(quote) = object.get("quote") {
                text(&format!("{path}.quote"), Some(quote), false, 500)?;
            }
            unknown(&path, object, &["event", "kind", "quote"])?;
        }
        if citations.is_empty() {
            return Err(at("citations", "Too small: expected array to have >=1 items"));
        }
        if citations.len() > 10 {
            return Err(at("citations", "Too big: expected array to have <=10 items"));
        }
        Ok(())
    }

    pub(super) fn parse(raw: &Json) -> Result<ConsolidationCandidate, Issue> {
        let Value::Object(object) = raw else {
            return Err(wrong("", "object", Some(raw)));
        };
        let mut object = object.clone();
        let action = object.get("action").and_then(Value::as_str).unwrap_or("").to_owned();
        let named = match action.as_str() {
            "add" => false,
            "update" | "supersede" | "confirm" => true,
            _ => {
                let expected = "'add' | 'update' | 'supersede' | 'confirm'";
                return Err(at(
                    "action",
                    format!("Invalid discriminator value. Expected {expected}"),
                ));
            }
        };
        if named {
            text("entry", object.get("entry"), false, 128)?;
        }
        let mut keys = vec!["action", "citations"];
        if named {
            keys.push("entry");
        }
        if action != "confirm" {
            keys.extend(["kind", "text", "why", "topic"]);
            let kind = object.get("kind").and_then(Value::as_str).and_then(MemoryKind::parse);
            if kind.is_none() {
                let kinds: Vec<String> = MemoryKind::ALL.iter().map(|kind| format!("\"{kind}\"")).collect();
                return Err(at(
                    "kind",
                    format!("Invalid option: expected one of {}", kinds.join("|")),
                ));
            }
            let said = text("text", object.get("text"), true, 1_000)?;
            object.insert("text".into(), said.into());
            if let Some(why) = object.get("why") {
                let why = text("why", Some(why), true, 1_000)?;
                object.insert("why".into(), why.into());
            }
            match object.get("topic") {
                None => {}
                Some(Value::String(topic)) => {
                    if topic.chars().count() > 64 {
                        return Err(at("topic", "Too big: expected string to have <=64 characters"));
                    }
                    if !regexp!("^[a-z0-9]+(?:-[a-z0-9]+)*$", "").test(topic) {
                        return Err(at("topic", "a memory topic is kebab-case"));
                    }
                }
                topic => return Err(wrong("topic", "string", topic)),
            }
        }
        citations(object.get("citations"))?;
        unknown("", &object, &keys)?;
        orrery_js::json::from_value(Value::Object(object)).map_err(|error| at("", error))
    }
}
