//! Hooks (#1950, experimental flag `hooks`; docs/hooks.md): the fixed bounds of the hook contract.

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

/// The generated bounds, as sizes.
pub const HOOK_LIMITS: HookLimits = HookLimits {
    text_chars: crate::HOOK_LIMITS.text_chars as usize,
    envelope_bytes: crate::HOOK_LIMITS.envelope_bytes as usize,
    envelope_full_bytes: crate::HOOK_LIMITS.envelope_full_bytes as usize,
    stdout_bytes: crate::HOOK_LIMITS.stdout_bytes as usize,
    response_bytes: crate::HOOK_LIMITS.response_bytes as usize,
    stderr_chars: crate::HOOK_LIMITS.stderr_chars as usize,
    reason_chars: crate::HOOK_LIMITS.reason_chars as usize,
    context_bytes: crate::HOOK_LIMITS.context_bytes as usize,
    note_chars: crate::HOOK_LIMITS.note_chars as usize,
    hooks_per_gate: crate::HOOK_LIMITS.hooks_per_gate as usize,
    match_pattern_chars: crate::HOOK_LIMITS.match_pattern_chars as usize,
    match_list_entries: crate::HOOK_LIMITS.match_list_entries as usize,
    id_chars: crate::HOOK_LIMITS.id_chars as usize,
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
