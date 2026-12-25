//! Hooks (#1950, experimental flag `hooks`; docs/hooks.md): the fixed bounds of the hook contract.

/// The most characters of one tool body in the run log (`TOOL_BODY_MAX_CHARS`).
const TOOL_BODY_MAX_CHARS: usize = 2_000;

#[derive(Debug, Clone, Copy)]
pub struct HookLimits {
    /// The most characters of one text field in an envelope; the run log's bound for a tool body.
    pub text_chars: usize,
    /// An envelope's most UTF-8 bytes, and with `payload: full`.
    pub envelope_bytes: usize,
    pub envelope_full_bytes: usize,
    /// The most bytes of a command hook's stdout; more is a failure.
    pub stdout_bytes: usize,
    /// The most bytes of an `http` hook's response body (#1942); more is a failure.
    pub response_bytes: usize,
    /// The characters of stderr kept as an exit-2 reason.
    pub stderr_chars: usize,
    /// A decision's `reason`, in characters.
    pub reason_chars: usize,
    /// A `prompt.pre` decision's `context`, in UTF-8 bytes; also the total over every hook at one gate.
    pub context_bytes: usize,
    /// A `permission.request` decision's `note`, in characters.
    pub note_chars: usize,
    /// The most hooks that run for one gate.
    pub hooks_per_gate: usize,
    /// A matcher: characters in one pattern, and patterns in one list.
    pub match_pattern_chars: usize,
    pub match_list_entries: usize,
    /// A hook id, in characters.
    pub id_chars: usize,
}

pub const HOOK_LIMITS: HookLimits = HookLimits {
    text_chars: TOOL_BODY_MAX_CHARS,
    envelope_bytes: 64 * 1024,
    envelope_full_bytes: 1024 * 1024,
    stdout_bytes: 64 * 1024,
    response_bytes: 64 * 1024,
    stderr_chars: 2_000,
    reason_chars: 2_000,
    context_bytes: 4 * 1024,
    note_chars: 500,
    hooks_per_gate: 8,
    match_pattern_chars: 256,
    match_list_entries: 64,
    id_chars: 64,
};

/// A timeout's default and most, in whole seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookTimeoutBounds {
    pub default: i64,
    pub max: i64,
}

/// Timeouts in whole seconds, by the kind of event a hook names.
#[derive(Debug, Clone, Copy)]
pub struct HookTimeoutSeconds {
    /// `tool.pre` and `permission.request`.
    pub security: HookTimeoutBounds,
    /// Every other gate.
    pub gate: HookTimeoutBounds,
    /// Every observe event.
    pub observe: HookTimeoutBounds,
}

pub const HOOK_TIMEOUT_SECONDS: HookTimeoutSeconds = HookTimeoutSeconds {
    security: HookTimeoutBounds { default: 5, max: 30 },
    gate: HookTimeoutBounds { default: 30, max: 600 },
    observe: HookTimeoutBounds { default: 30, max: 600 },
};
