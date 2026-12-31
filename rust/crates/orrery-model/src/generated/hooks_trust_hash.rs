//! Generated from packages/core/src/hooks/trust-hash.ts by rust/schema-export. Do not edit.

use orrery_js::regexp::RegExp;
use std::sync::LazyLock;

/// A `sha256:` digest of 64 lowercase hex digits.
pub static HOOK_DIGEST: LazyLock<&RegExp> = LazyLock::new(|| orrery_js::regexp!(r"^sha256:[0-9a-f]{64}$", ""));
