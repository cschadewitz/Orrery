//! Hooks (#1933, experimental flag `hooks`; docs/hooks.md): the flag, and what is said while it is off.

/// The experimental flag hooks are behind.
pub const HOOKS_FLAG: &str = "hooks";

/// How the owner turns hooks on, for a refusal while they are off.
pub const HOOKS_OPT_IN: &str =
    "opt in with `experimental: { hooks: true }` in orrery.config.yaml (or ORRERY_EXPERIMENTAL=hooks)";

/// What a runner, gate or command refuses with while hooks are off in its process.
pub const HOOKS_OFF_MESSAGE: &str = "hooks are off: they are experimental; opt in with `experimental: { hooks: true }` in orrery.config.yaml (or ORRERY_EXPERIMENTAL=hooks)";

/// What a file that holds hooks is refused with while the flag is off.
pub const HOOKS_FLAG_OFF_MESSAGE: &str = "hooks are experimental and off here (opt in with `experimental: { hooks: true }` in orrery.config.yaml (or ORRERY_EXPERIMENTAL=hooks)); a file that declares them is refused rather than run without them";
