//! Generated from packages/protocol/src/event-support.ts by rust/schema-export. Do not edit.

/// The type of [`HOOK_VIA_SINCE`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HookViaSince {
    pub major: i64,
    pub minor: i64,
}

/// The protocol that first carries the `hook` variant of `via` (#1943, protocol 2.135, the hooks
/// branch's block): `{ hook, delivery }` on a verified actor, in run events (`actor.via`) and on
/// `RunSummaryView.startedBy` and `cancelledBy`. A client from 2.85 to 2.134 parses `via` as the
/// coordinator's only, so a hook's `via` would fail its parse.
pub const HOOK_VIA_SINCE: HookViaSince = HookViaSince { major: 2, minor: 135 };
