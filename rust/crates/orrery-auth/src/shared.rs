//! Names of the coordinator and the dashboard that crates below theirs use too.

use crate::principal::Permission;

/// The experimental flag everything about the dashboard is behind. From
/// packages/daemon/src/dashboard/options.ts.
pub const DASHBOARD_FLAG: &str = "daemon-dashboard";

/// What a coordinator action may need beyond the reads, at most: start, control and answer, the
/// plan write a Request needs, and proposing a view (`ui.propose`, #1974: `ui.views.save` alone,
/// recorded as an agent's whatever the approver holds). Never configuration, standing grants,
/// secrets, memory, maintenance, or a person's decision about a view (`ui.manage`). From
/// packages/daemon/src/coordinator/gateway.ts.
pub const COORDINATOR_ACTION_PERMISSIONS: &[Permission] = &[
    Permission::RunsStart,
    Permission::RunsControl,
    Permission::InputsAnswer,
    Permission::PlanWrite,
    Permission::UiPropose,
];
