//! The prompts a dry run's agent visits would have sent (#1380).

use std::cell::RefCell;

use orrery_js::json::{quote, stringify};
use orrery_model::{
    DRY_RUN_MAX_PROMPT_BYTES, DRY_RUN_MAX_PROMPTS_BYTES, DryRunSimulatedPrompts, DryRunSimulatedPromptsPrompts,
};
use serde::Serialize;

const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// The UTF-8 bytes `value` takes on the wire as JSON, escapes included.
pub fn json_bytes<T: Serialize + ?Sized>(value: &T) -> usize {
    stringify(value).len()
}

/// The longest prefix of `text` whose JSON form fits in `max` bytes, never ending inside a character.
pub fn cut_to_json_bytes(text: &str, max: usize) -> &str {
    // The quotes around it.
    let mut bytes = 2;
    for (at, char) in text.char_indices() {
        bytes += match char {
            ' '..='~' if !matches!(char, '"' | '\\') => 1,
            _ => quote(char.encode_utf8(&mut [0; 4])).len() - 2,
        };
        if bytes > max {
            return &text[..at];
        }
    }
    text
}

struct Collected {
    prompts: Vec<DryRunSimulatedPromptsPrompts>,
    omitted: i64,
    /// The size of the value so far, with room for the largest `omitted` count.
    bytes: usize,
}

/// Held in memory for the caller that started the dry run. Bounded on the wire, not in characters:
/// each text takes at most `DRY_RUN_MAX_PROMPT_BYTES` as JSON (cut there and marked `truncated`), and
/// the whole value at most `DRY_RUN_MAX_PROMPTS_BYTES`; a visit past that is counted in `omitted`.
pub struct SimulatedPromptCollector(RefCell<Collected>);

impl Default for SimulatedPromptCollector {
    fn default() -> Self {
        SimulatedPromptCollector(RefCell::new(Collected {
            prompts: Vec::new(),
            omitted: 0,
            bytes: json_bytes(&DryRunSimulatedPrompts {
                prompts: Vec::new(),
                omitted: MAX_SAFE_INTEGER,
            }),
        }))
    }
}

impl SimulatedPromptCollector {
    pub fn record(&self, run_id: &str, node_id: &str, prompt: &str) {
        let text = cut_to_json_bytes(prompt, DRY_RUN_MAX_PROMPT_BYTES as usize);
        let entry = DryRunSimulatedPromptsPrompts {
            truncated: text.len() < prompt.len(),
            ..DryRunSimulatedPromptsPrompts::new(run_id.to_owned(), node_id.to_owned(), text.to_owned())
        };
        let mut collected = self.0.borrow_mut();
        // An entry after the first follows a comma.
        let cost = json_bytes(&entry) + usize::from(!collected.prompts.is_empty());
        if collected.bytes + cost > DRY_RUN_MAX_PROMPTS_BYTES as usize {
            collected.omitted += 1;
            return;
        }
        collected.bytes += cost;
        collected.prompts.push(entry);
    }

    pub fn value(&self) -> DryRunSimulatedPrompts {
        let collected = self.0.borrow();
        DryRunSimulatedPrompts {
            prompts: collected.prompts.clone(),
            omitted: collected.omitted,
        }
    }
}
