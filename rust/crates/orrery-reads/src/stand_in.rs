//! What another piece owns and has not handed over yet, with the shape this crate needs of it:
//!
//! | Here | From |
//! | --- | --- |
//! | `standing_rule_preview` | GUARDS, daemon/src/standing-preview.ts |

use orrery_model::{HumanInputRequest, RunState};
use orrery_protocol::StandingRulePreview;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StandingDecision {
    Allow,
    Deny,
}

pub fn standing_rule_preview(
    request: &HumanInputRequest,
    _state: &RunState,
    _agent_id: &str,
    _decision: StandingDecision,
) -> Option<StandingRulePreview> {
    if request.kind != orrery_model::HumanInputRequestKind::Permission {
        return None;
    }
    todo!("GUARDS: standing_rule_preview")
}
