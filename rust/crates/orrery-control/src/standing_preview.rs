//! `standingRulePreview` and `chosenStandingRules` until GUARDS hands over standing-preview.ts.

use orrery_model::{HumanInputRequest, PermissionRule, RunState};
use orrery_protocol::{AlwaysDecisionDecision, StandingRulePreview, StandingRulePreviewRules};

pub(crate) struct ChosenRules {
    pub rules: Vec<PermissionRule>,
    pub broader: bool,
}

pub(crate) fn standing_rule_preview(
    request: &HumanInputRequest,
    _state: &RunState,
    _agent_id: &str,
    _decision: AlwaysDecisionDecision,
) -> Option<StandingRulePreview> {
    todo!("GUARDS: standing-preview.ts, for {}", request.id)
}

/// The rules a save names by its `previewRef`, or `None` when it names none of them.
pub(crate) fn chosen_standing_rules(preview: &StandingRulePreviewRules, reference: &str) -> Option<ChosenRules> {
    if preview.r#ref == reference {
        return Some(ChosenRules {
            rules: preview.rules.clone(),
            broader: false,
        });
    }
    let wider = preview
        .broader
        .iter()
        .flatten()
        .find(|entry| entry.r#ref == reference)?;
    Some(ChosenRules {
        rules: wider.rules.clone(),
        broader: true,
    })
}
