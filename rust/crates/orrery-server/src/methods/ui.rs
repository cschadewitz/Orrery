//! Agent-designed UI (#1965, #1967, #1968, #1972), with the experimental `agent-ui` flag on.

use orrery_auth::MethodTable;
use orrery_base::system_clock;
use orrery_core::features::feature_enabled;
use orrery_ui::catalog_methods::ui_catalog_methods;
use orrery_ui::data::ui_data_methods;
use orrery_ui::feedback::ui_feedback_methods;
use orrery_ui::view_methods::ui_view_methods;

use super::MethodSources;

pub(super) fn add(table: &mut MethodTable, sources: &MethodSources) {
    let agent_ui = sources.reads.is_some() && feature_enabled("agent-ui");
    // Both are reads that touch no store (#1965, 2.140), so a `--read-only` daemon answers them too.
    if agent_ui {
        table.extend(ui_catalog_methods(system_clock()));
    }
    if let Some(views) = &sources.ui {
        // A person's own views (#1967, 2.141): only where a view service was constructed.
        table.extend(ui_view_methods(views));
        // A person's comments on their own views (#1972, 2.143): the same service, the same journal.
        table.extend(ui_feedback_methods(views));
    }
    // `ui.data.query` (#1968, 2.142): a read, so a `--read-only` daemon answers it. Every binding is read
    // through this table again as the caller, never from a model here.
    if let Some(data) = sources.ui_data.as_ref().filter(|_| agent_ui) {
        table.extend(ui_data_methods(data.clone()));
    }
}
