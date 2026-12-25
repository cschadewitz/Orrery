//! Names other pieces own and have not handed over yet, with the shape this crate needs of them.
//! Each one goes when the real one lands:
//!
//! | Here | From |
//! | --- | --- |
//! | `preview_recovery` | ADMISSION, engine/src/recovery-preview.ts |
//! | `workflow_revision` | CORE, engine/src/orchestrator.ts |
//! | `standing_rule_preview` | GUARDS, daemon/src/standing-preview.ts |

use orrery_base::Result;
use orrery_model::{HumanInputRequest, RecoveryAssessment, RunState, WorkflowDefinition};
use orrery_protocol::StandingRulePreview;
use orrery_store::Stores;

#[expect(dead_code, reason = "nothing reads them until the preview is there")]
pub struct PreviewRecoveryOptions<'a> {
    pub checkpoint: Option<&'a str>,
    pub principal_id: Option<&'a str>,
    pub artifacts: bool,
    pub current_workflow_version: Option<String>,
    pub current_config_generation: Option<String>,
}

pub async fn preview_recovery(
    _stores: &Stores,
    _run_id: &str,
    _options: PreviewRecoveryOptions<'_>,
) -> Result<RecoveryAssessment> {
    todo!("ADMISSION: preview_recovery")
}

pub fn workflow_revision(_def: &WorkflowDefinition) -> String {
    todo!("CORE: workflow_revision")
}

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
