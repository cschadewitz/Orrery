//! Names other pieces own and have not handed over yet, with the shape this crate needs of them.
//! Each one goes when the real one lands:
//!
//! | Here | From |
//! | --- | --- |
//! | `preview_recovery` | ADMISSION, engine/src/recovery-preview.ts |
//! | `workflow_revision` | CORE, engine/src/orchestrator.ts |

use orrery_base::Result;
use orrery_model::{RecoveryAssessment, WorkflowDefinition};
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
