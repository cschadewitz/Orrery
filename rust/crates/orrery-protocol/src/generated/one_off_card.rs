//! Generated from packages/protocol/src/one-off-card.ts by rust/schema-export. Do not edit.

/// The type of [`ONE_OFF_SHELL_WORDS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OneOffShellWords {
    pub any: &'static str,
    pub some: &'static str,
    pub none: &'static str,
    pub unknown: &'static str,
}

/// Whether an agent may run shell commands without asking, in words.
pub const ONE_OFF_SHELL_WORDS: OneOffShellWords = OneOffShellWords {
    any: "Can run any shell command without asking you",
    some: "Can run some shell commands without asking you",
    none: "Cannot run a shell command without asking you",
    unknown: "Might run shell commands without asking you: Orrery could not tell",
};

pub const ONE_OFF_SPENDING_WORDS: &str =
    "The limit counts turns, not cost. Orrery has no spending cap that covers every agent.";

/// What the graph cannot say about commands: a card must never imply that none run.
pub const ONE_OFF_HOOKS_WORDS: &str =
    "Hooks set in your configuration can run commands during this workflow too. They are not listed here.";

pub const ONE_OFF_PUBLISHED_WORDS: &str = "Its prompts and conditions are not shown here.";
