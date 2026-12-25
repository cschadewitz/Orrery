//! One-off workflows (#2440, incubating flag `one-off-workflows`, which also needs `coordinator`):
//! the coordinator writes a graph for one task, a person approves it once, and it runs without being
//! saved as a workflow. The function of packages/core/src/model/one-off.ts; its data is in
//! `generated::model_one_off`. What a graph may hold is decided by `orrery_core::workflow::one_off`.

use crate::features::{FeatureContext, feature_enabled_in};
use crate::generated::model_one_off::ONE_OFF_WORKFLOWS_FLAG;

/// Whether one-off workflows are on: the flag, and the coordinator it needs.
pub fn one_off_workflows_enabled(context: &FeatureContext<'_>) -> bool {
    feature_enabled_in(ONE_OFF_WORKFLOWS_FLAG, context) && feature_enabled_in("coordinator", context)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_both_flags() {
        let enabled = |names: &str| {
            let env = |name: &str| (name == "ORRERY_INCUBATING").then(|| names.to_owned());
            let experimental = |name: &str| (name == "ORRERY_EXPERIMENTAL").then(|| names.to_owned());
            let read = |name: &str| env(name).or_else(|| experimental(name));
            one_off_workflows_enabled(&FeatureContext {
                env: Some(&read),
                opt_ins: Some(&Default::default()),
            })
        };
        assert!(!enabled("one-off-workflows"));
        assert!(!enabled("coordinator"));
        assert!(enabled("one-off-workflows,coordinator"));
    }
}
