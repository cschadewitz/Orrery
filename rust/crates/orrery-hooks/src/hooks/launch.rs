//! Hooks (#1937, experimental flag `hooks`; docs/hooks.md "Trust"): the checks a command hook passes
//! at the moment it is launched, after any earlier check, every attempt.
//!
//! 1. **Trust**: `HookTrustStore::check` reads the store afresh, so a revocation or an edited
//!    definition or program reaches this attempt. Only a `trusted` answer goes on, and only the
//!    pinned copy it names, with the digest it was trusted with, is what runs: never the file the
//!    definition points to.
//! 2. **Writable roots, now**: the program's real path (where the definition points now) and the
//!    interpreter's must lie outside every directory agents can write at this moment, as the caller
//!    resolves them for the event's run: the configuration's roots and every live session's,
//!    directories a session added included. Loading a configuration checks its own roots; that is
//!    a preflight, and a session may since have added a directory that holds the program. A root
//!    whose real path cannot be found is refused rather than assumed elsewhere.
//!
//! Any refusal is a skip with a fixed reason; nothing here reads a file's content but the trust
//! store's own reads.

use orrery_base::Result;
use orrery_core::hooks::{
    DeclaredHook, HookCommandVariables, HookRefusedRoot, expand_hook_word, hook_path_contains, hook_real_path,
};
use orrery_store::{HookDeliverySettle, HookFailureReason, HookSkipReason, HookTrustCheck, HookUntrustedReason};

use super::setup::HookSetup;
use crate::hook_runner::PinnedHookProgram;

/// What a hook's command may launch now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookLaunched {
    pub program: PinnedHookProgram,
    pub interpreter: Option<String>,
}

/// Why a hook may not be launched now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookLaunchRefused {
    Skip(HookSkipReason),
    /// The check itself failed (an error, not an answer).
    TrustCheckFailed,
}

impl HookLaunchRefused {
    /// The fixed code.
    pub fn as_str(self) -> &'static str {
        match self {
            HookLaunchRefused::Skip(reason) => reason.as_str(),
            HookLaunchRefused::TrustCheckFailed => HookFailureReason::TrustCheckFailed.as_str(),
        }
    }

    /// How a delivery that was refused ends.
    pub(super) fn settle(self) -> HookDeliverySettle {
        match self {
            HookLaunchRefused::Skip(reason) => HookDeliverySettle::Skipped { reason },
            HookLaunchRefused::TrustCheckFailed => HookDeliverySettle::Failed {
                reason: HookFailureReason::TrustCheckFailed,
                outcome: None,
            },
        }
    }
}

/// The trust store's refusal as the journal records it.
pub(super) fn untrusted(reason: HookUntrustedReason) -> HookLaunchRefused {
    HookLaunchRefused::Skip(match reason {
        HookUntrustedReason::Untrusted => HookSkipReason::Untrusted,
        HookUntrustedReason::DefinitionChanged => HookSkipReason::DefinitionChanged,
        HookUntrustedReason::ProgramMoved => HookSkipReason::ProgramMoved,
        HookUntrustedReason::ProgramChanged => HookSkipReason::ProgramChanged,
        HookUntrustedReason::ProgramUnreadable => HookSkipReason::ProgramUnreadable,
        HookUntrustedReason::PinnedCopyDamaged => HookSkipReason::PinnedCopyDamaged,
    })
}

/// What `hook`'s command may launch now, or why it may not. `roots` is asked once the hook is known to
/// be trusted and its program found: every directory agents can write now for the event's run.
pub async fn hook_launch(
    hook: &DeclaredHook,
    setup: &HookSetup,
    variables: &HookCommandVariables,
    roots: impl AsyncFnOnce() -> Result<Vec<HookRefusedRoot>>,
) -> std::result::Result<HookLaunched, HookLaunchRefused> {
    let skip = |reason| Err(HookLaunchRefused::Skip(reason));
    let Some(command) = &hook.definition.command else {
        return skip(HookSkipReason::HandlerUnavailable);
    };
    let trusted = match setup.trust.check(hook, variables).await {
        Ok(HookTrustCheck::Trusted(trusted)) => trusted,
        Ok(HookTrustCheck::Untrusted { reason, .. }) => return Err(untrusted(reason)),
        Err(_) => return Err(HookLaunchRefused::TrustCheckFailed),
    };
    let (Some(path), Some(digest)) = (trusted.program, trusted.program_digest) else {
        return skip(HookSkipReason::DefinitionChanged);
    };
    let rules = setup.rules();
    let resolve = async |path: &str| {
        let real = hook_real_path(path, rules, setup.real_path_of()).await;
        real.map_err(|_| HookLaunchRefused::Skip(HookSkipReason::ProgramInWritableRoot))
    };
    let program = expand_hook_word(&command.program, variables).map_err(|_| HookLaunchRefused::TrustCheckFailed)?;
    let mut paths = vec![resolve(&program).await?];
    if let Some(interpreter) = &trusted.interpreter {
        paths.push(resolve(interpreter).await?);
    }
    for root in roots().await.map_err(|_| HookLaunchRefused::TrustCheckFailed)? {
        let real = resolve(&root.path).await?;
        if paths.iter().any(|path| hook_path_contains(&real, path, rules)) {
            return skip(HookSkipReason::ProgramInWritableRoot);
        }
    }
    Ok(HookLaunched {
        program: PinnedHookProgram { path, digest },
        interpreter: trusted.interpreter,
    })
}
