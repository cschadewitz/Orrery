//! What packages/core/src/model/agent.ts has beside its types: those are generated, and the rules of a
//! permission policy are in [`crate::permission`].

use crate::{SessionConfigOption, SessionConfigOptionSelectOptions, SessionConfigSelectOption};

/// Every value a select offers, flattening groups. Empty for a boolean.
pub fn config_option_values(option: &SessionConfigOption) -> Vec<&SessionConfigSelectOption> {
    let SessionConfigOption::Select(select) = option else {
        return Vec::new();
    };
    match &select.options {
        SessionConfigOptionSelectOptions::Options(options) => options.iter().collect(),
        SessionConfigOptionSelectOptions::Groups(groups) => groups.iter().flat_map(|group| &group.options).collect(),
    }
}
