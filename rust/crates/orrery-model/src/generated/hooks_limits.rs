//! Generated from packages/core/src/hooks/limits.ts by rust/schema-export. Do not edit.

/// The type of [`HOOK_LIMITS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HookLimits {
    pub text_chars: i64,
    pub envelope_bytes: i64,
    pub envelope_full_bytes: i64,
    pub stdout_bytes: i64,
    pub response_bytes: i64,
    pub stderr_chars: i64,
    pub reason_chars: i64,
    pub context_bytes: i64,
    pub note_chars: i64,
    pub hooks_per_gate: i64,
    pub match_pattern_chars: i64,
    pub match_list_entries: i64,
    pub id_chars: i64,
}

pub const HOOK_LIMITS: HookLimits = HookLimits {
    text_chars: 2_000,
    envelope_bytes: 65_536,
    envelope_full_bytes: 1_048_576,
    stdout_bytes: 65_536,
    response_bytes: 65_536,
    stderr_chars: 2_000,
    reason_chars: 2_000,
    context_bytes: 4_096,
    note_chars: 500,
    hooks_per_gate: 8,
    match_pattern_chars: 256,
    match_list_entries: 64,
    id_chars: 64,
};
