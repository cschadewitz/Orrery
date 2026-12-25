//! Gates (#1940, experimental flag `hooks`; docs/hooks.md): what the `run.admit` and `prompt.pre`
//! decision points make of a gate's verdict. Kept apart from `gates.rs`, which asks the gates; this
//! file only turns a verdict into what a decision point records or sends.
//!
//! - **A refusal or a block** names the gate that decided it and, when that gate failed, the fixed
//!   failure code (never what it threw). Its reason is kept only for a gate that opted in, and then
//!   only redacted by the run's redaction and cut to `HOOK_LIMITS.reason_chars`, in `details.reason`,
//!   never in the message (`retained_gate_reason`).
//! - **Added context** (`prompt.pre` only) is appended, never a rewrite: one block per gate that
//!   answered one, labelled `<orrery-hook id="...">` with the gate's id, redacted by the run's
//!   redaction, and at most `HOOK_LIMITS.context_bytes` of UTF-8 over every block of one prompt
//!   (labels aside). Text in it that spells the label is defused, so a gate cannot close its own
//!   block and write what looks like Orrery's prompt or another gate's block. Context a block did
//!   not have room for is cut at a character boundary, and a block with no room left is dropped.

use orrery_core::hooks::{HOOK_LIMITS, HookEventName};
use orrery_js::{regexp, string};
use serde::Serialize;

use super::gates::{GateAnswerRecord, GateDecidedBy, retained_gate_reason};

/// How a decision point redacts: the run's `redact_secrets`, or a launch's equivalent before the run exists.
pub type GateRedaction<'a> = dyn Fn(&str) -> String + 'a;

/// What a decision point records when a gate refused or blocked. Fixed text and ids, and an opted-in reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateRefusal {
    pub message: String,
    pub details: GateRefusalDetails,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GateRefusalDetails {
    pub gate: String,
    pub failed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// The most labelled blocks one prompt takes: the `agent.turn.started` record's bound.
pub const PROMPT_HOOK_BLOCKS: usize = 16;

/// The strongest decision in a message's words.
#[derive(Debug, Clone, Copy)]
pub struct GateRefusalWords<'a> {
    /// `refused the run`, `blocked the prompt`.
    pub decided: &'a str,
    pub counts_as: &'a str,
}

/// The refusal of `event`'s decision point once its verdict is the strongest decision.
pub fn gate_refusal(
    event: HookEventName,
    decided_by: Option<&GateDecidedBy>,
    redact: &GateRedaction<'_>,
    words: GateRefusalWords<'_>,
) -> GateRefusal {
    let gate = redact(decided_by.map_or("(unknown)", |by| &by.gate_id));
    let reason = decided_by
        .and_then(|by| by.reason.as_deref())
        .map(|reason| retained_gate_reason(reason, redact));
    let failure = decided_by.and_then(|by| by.failure.clone());
    GateRefusal {
        message: match failure.as_deref().filter(|failure| !failure.is_empty()) {
            Some(failure) => format!(
                "{event} gate {gate} failed ({failure}), which counts as {}",
                words.counts_as
            ),
            None => format!("{event} gate {gate} {}", words.decided),
        },
        details: GateRefusalDetails {
            gate,
            failed: decided_by.is_some_and(|by| by.failed),
            failure,
            reason,
        },
    }
}

/// One labelled block appended to a prompt: the gate's id and the block's size, label included.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PromptHookBlock {
    pub gate: String,
    pub bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptHookContext {
    /// The prompt as it is sent: the original, then each block. The original is never changed.
    pub prompt: String,
    /// The blocks appended, in order; empty when no gate added context.
    pub blocks: Vec<PromptHookBlock>,
}

/// `text` cut to at most `bytes` of UTF-8, at a character boundary.
pub fn cut_utf8(text: &str, bytes: usize) -> String {
    if string::byte_len(text) <= bytes {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut used = 0;
    for char in text.chars() {
        let size = string::byte_len(char.encode_utf8(&mut [0; 4]));
        if used + size > bytes {
            break;
        }
        out.push(char);
        used += size;
    }
    out
}

/// A gate id as a label carries it: only characters that cannot end the attribute.
pub(crate) fn label_id(id: &str) -> String {
    let safe = regexp!(r"[^A-Za-z0-9._:/-]", "g").replace(id, "_");
    string::slice(&safe, 0, Some(HOOK_LIMITS.id_chars as isize))
}

/// Text with every spelling of the label defused, so it cannot open or close a block.
pub(crate) fn defused(text: &str) -> String {
    regexp!(r"<(\/?)(\s*)(orrery-hook)", "gi").replace(text, "&lt;$1$2$3")
}

/// `prompt` with the context `answers` added, as labelled blocks: redacted, defused and bounded.
/// The answers are a `prompt.pre` verdict's, in the order the gates were asked.
pub fn append_prompt_hook_context(
    prompt: &str,
    answers: &[GateAnswerRecord],
    redact: &GateRedaction<'_>,
) -> PromptHookContext {
    let mut blocks = Vec::new();
    let mut out = prompt.to_owned();
    let mut budget = HOOK_LIMITS.context_bytes;
    for GateAnswerRecord { gate_id, answer } in answers {
        if blocks.len() >= PROMPT_HOOK_BLOCKS || budget == 0 {
            break;
        }
        let Some(raw) = answer.context.as_deref().filter(|raw| !string::trim(raw).is_empty()) else {
            continue;
        };
        let text = cut_utf8(&defused(&redact(raw)), budget);
        if string::trim(&text).is_empty() {
            continue;
        }
        budget -= string::byte_len(&text);
        let gate = label_id(&redact(gate_id));
        let block = format!("<orrery-hook id=\"{gate}\">\n{text}\n</orrery-hook>");
        blocks.push(PromptHookBlock {
            gate,
            bytes: string::byte_len(&block),
        });
        out.push_str("\n\n");
        out.push_str(&block);
    }
    PromptHookContext { prompt: out, blocks }
}
