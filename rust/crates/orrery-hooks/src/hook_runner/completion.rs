//! Hooks (#1935, #2073, experimental flag `hooks`; docs/hooks.md "The `command` handler's contract"):
//! what the runner knows about the end of everything a command hook started, and the one check a
//! dispatcher must pass a result through before it acts on it.
//!
//! [`require_verified_completion`] passes only `verified`. The dispatcher (#1937) takes a hook's
//! answer only from what it returns; anything else counts as the event's failure decision.

use std::ops::Deref;

use super::command::HookCommandResult;

orrery_schema::string_enum! {
    /// What is known of the end of everything a hook started.
    pub enum HookCompletion {
        /// The hook ran in a pid namespace of its own (the `pid-namespace` route) and the kernel showed
        /// the end of the namespace's first process, Orrery's holder, which it does not let happen
        /// before every other process in the namespace has gone. Nothing the hook starts can leave the
        /// namespace, so that end covers every descendant. It is a statement about process lifetime
        /// only: it says nothing about the files or the network the hook used.
        Verified = "verified",
        /// The program exited, both output pipes closed and what Orrery watched showed nothing of the
        /// hook's still running, but a descendant could have left what was watched. Given by the
        /// `cgroup` route (the leaf's `populated 0`: the hook's account may move a descendant out of the
        /// leaf, so an empty leaf proves only what stayed in it). The result's `completion_reason` says
        /// so. `observed` never authorizes a dispatch.
        Observed = "observed",
        /// The runner stopped the hook and did not see that end.
        Unknown = "unknown",
        /// The hook's program was not started.
        NotStarted = "not-started",
    }
}

/// A result [`require_verified_completion`] passed. Nothing else makes one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedHookCommandResult(HookCommandResult);

impl Deref for VerifiedHookCommandResult {
    type Target = HookCommandResult;

    fn deref(&self) -> &HookCommandResult {
        &self.0
    }
}

/// A result whose completion is not `verified`: it cannot authorize a dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{}", self.message())]
pub struct HookCompletionUnverified {
    /// Never `verified`.
    pub completion: HookCompletion,
}

impl HookCompletionUnverified {
    fn message(&self) -> &'static str {
        match self.completion {
            HookCompletion::Observed => {
                "the hook's end was only observed (nothing was seen running where Orrery watched, but a descendant could have left it), not verified by a containment the hook cannot leave: its result cannot authorize a dispatch"
            }
            HookCompletion::Unknown => {
                "the hook was stopped and its end was not seen: its result cannot authorize a dispatch"
            }
            HookCompletion::NotStarted | HookCompletion::Verified => {
                "the hook did not start: its result cannot authorize a dispatch"
            }
        }
    }
}

/// `result`, once its completion is `verified`.
pub fn require_verified_completion(
    result: HookCommandResult,
) -> Result<VerifiedHookCommandResult, HookCompletionUnverified> {
    match result.completion {
        HookCompletion::Verified => Ok(VerifiedHookCommandResult(result)),
        completion => Err(HookCompletionUnverified { completion }),
    }
}

/// Why the `cgroup` route's ends are only `observed`: the result's `completion_reason` when it ran
/// there (docs/hooks.md "Containment").
pub const HOOK_CGROUP_OBSERVED_REASON: &str = "cgroup only: the leaf was empty and the hook's pipes closed, but the hook's own account may move a descendant out of the leaf, so this shows what stayed in it, not that every descendant stopped";

/// What a route saw of the end of a hook it ran, and that it had started the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookEndSeen {
    /// The cgroup leaf's `populated 0` and both of the hook's pipes closed, each within the grace.
    Cgroup {
        started: bool,
        leaf_empty: bool,
        pipes_closed: bool,
    },
    /// The end of the namespace's first process (the holder), read through Orrery's descriptor for it.
    PidNamespace { started: bool, holder_ended: bool },
}

/// The completion `seen` amounts to. Only the pid namespace's shown end is `verified`; the cgroup
/// leaf's, however complete, is `observed`, since membership of the leaf is not enforced
/// independently of the hook's account. An end not seen is `unknown`; a program never started is
/// `not-started` once its end is seen.
pub fn hook_end_completion(seen: HookEndSeen) -> HookCompletion {
    let (started, ended, best) = match seen {
        HookEndSeen::Cgroup {
            started,
            leaf_empty,
            pipes_closed,
        } => (started, leaf_empty && pipes_closed, HookCompletion::Observed),
        HookEndSeen::PidNamespace { started, holder_ended } => (started, holder_ended, HookCompletion::Verified),
    };
    if !ended {
        HookCompletion::Unknown
    } else if !started {
        HookCompletion::NotStarted
    } else {
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hook_runner::command::HookCommandOutcome;
    use orrery_model::hooks::HookDecisionValue;

    fn result(completion: HookCompletion) -> HookCommandResult {
        HookCommandResult {
            exit_code: Some(0),
            scratch_removed: true,
            duration_ms: 1,
            ..HookCommandResult::new(HookCommandOutcome::Ok, HookDecisionValue::Continue, completion)
        }
    }

    #[test]
    fn anything_but_verified_is_refused_even_with_the_hooks_own_continue() {
        for (completion, message) in [
            (
                HookCompletion::Observed,
                "the hook's end was only observed (nothing was seen running where Orrery watched, but a descendant could have left it), not verified by a containment the hook cannot leave: its result cannot authorize a dispatch",
            ),
            (
                HookCompletion::Unknown,
                "the hook was stopped and its end was not seen: its result cannot authorize a dispatch",
            ),
            (
                HookCompletion::NotStarted,
                "the hook did not start: its result cannot authorize a dispatch",
            ),
        ] {
            let refused = require_verified_completion(result(completion)).unwrap_err();
            assert_eq!(refused, HookCompletionUnverified { completion });
            assert_eq!(refused.to_string(), message);
        }
    }

    #[test]
    fn verified_passes_as_the_same_result() {
        let given = result(HookCompletion::Verified);
        assert_eq!(*require_verified_completion(given.clone()).unwrap(), given);
    }

    #[test]
    fn what_each_route_saw_amounts_to_a_completion() {
        let cgroup = |started, leaf_empty, pipes_closed| HookEndSeen::Cgroup {
            started,
            leaf_empty,
            pipes_closed,
        };
        let namespace = |started, holder_ended| HookEndSeen::PidNamespace { started, holder_ended };
        for (seen, completion) in [
            (cgroup(true, true, true), HookCompletion::Observed),
            (cgroup(true, true, false), HookCompletion::Unknown),
            (cgroup(true, false, true), HookCompletion::Unknown),
            (cgroup(false, true, true), HookCompletion::NotStarted),
            (namespace(true, true), HookCompletion::Verified),
            (namespace(true, false), HookCompletion::Unknown),
            (namespace(false, true), HookCompletion::NotStarted),
        ] {
            assert_eq!(hook_end_completion(seen), completion, "{seen:?}");
        }
    }
}
