//! packages/protocol/src/hooks.ts: what of a hook's end a client may be sent. The types are generated.

pub use crate::generated::hooks::*;

/// `result` as its client may be sent it. One that did not ask with `assurance` is not told a route or
/// an assurance it may not know: what is left is the bare `observed`, never `verified`.
pub fn hooks_test_for_reader(mut result: HooksTestResult, assurance: bool) -> HooksTestResult {
    if !assurance {
        result.assurance = None;
        result.containment = result
            .containment
            .filter(|route| *route != HooksTestResultContainment::JobObject);
    }
    result
}

/// `delivery` as its client may be sent it: as [`hooks_test_for_reader`].
pub fn hook_delivery_for_reader(mut delivery: HookDeliveryView, assurance: bool) -> HookDeliveryView {
    if !assurance {
        delivery.assurance = None;
    }
    delivery
}
