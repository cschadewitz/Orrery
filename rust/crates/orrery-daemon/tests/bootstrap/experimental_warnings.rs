//! A daemon names the warning of an experimental feature in its log whenever it starts with the feature on,
//! by whichever path the owner opted in: `experimental:` in the configuration, or `ORRERY_EXPERIMENTAL`.
//! Neither passes through the review in the app's settings. From these suites of packages/cli/test:
//! agent-ui-experimental-warning-1978, daemon-dashboard-experimental-warning-2020,
//! feedback-triggers-experimental-warning-1852, hooks-experimental-warning-1950,
//! mobile-companion-experimental-warning-472, peer-collaboration-experimental-warning-1853 and
//! project-memory-experimental-warning-1814.

use orrery_base::json;
use orrery_core::features::feature_warning;
use orrery_js::json::stringify;
use orrery_testkit::TempWorkspace;
use pretty_assertions::assert_eq;

use crate::program::Served;
use crate::{TINY, TINY_CONFIG};

/// Each feature, and how its warning starts.
const FEATURES: [(&str, &str); 7] = [
    ("agent-ui", "Agent-designed views are experimental"),
    ("daemon-dashboard", "The daemon dashboard is experimental."),
    ("feedback-triggers", "Feedback triggers are experimental"),
    ("hooks", "Hooks are experimental."),
    ("mobile-companion", "The mobile companion is experimental."),
    ("peer-collaboration", "Peer collaboration is experimental."),
    ("project-memory", "Project memory is experimental"),
];

/// The log's lines about `feature`, from their level on, of a daemon started with this configuration and
/// environment.
fn warned(feature: &str, config: &str, env: &[(&str, &str)]) -> Vec<String> {
    let workspace = TempWorkspace::with_config(&format!("{TINY_CONFIG}{config}"));
    workspace.write("tiny.yaml", TINY);
    let logged = Served::start(&workspace, env).stopped();
    let field = format!("\"feature\":\"{feature}\"");
    let lines = logged.lines().filter(|line| line.contains(&field));
    lines.map(|line| line.split_once(' ').unwrap().1.to_owned()).collect()
}

fn warning(feature: &str) -> String {
    let fields = stringify(&json!({ "feature": feature }));
    format!("WARN  {} {fields}", feature_warning(feature))
}

#[test]
fn names_the_warning_in_the_log_when_the_configuration_opts_in() {
    for (feature, starts) in FEATURES {
        assert!(feature_warning(feature).starts_with(starts), "{feature}");
        let config = format!("experimental: {{ {feature}: true }}\n");
        assert_eq!(warned(feature, &config, &[]), [warning(feature)]);
    }
}

#[test]
fn names_it_too_when_the_environment_opts_in_with_no_configuration_entry() {
    for (feature, _) in FEATURES {
        let env = [("ORRERY_EXPERIMENTAL", feature)];
        assert_eq!(warned(feature, "", &env), [warning(feature)]);
    }
}

/// The switch for features that are not yet experimental does not turn one on that is.
#[test]
fn says_nothing_with_the_feature_off_whatever_the_incubating_switch_says() {
    for (feature, _) in FEATURES {
        let env = [("ORRERY_INCUBATING", feature)];
        assert_eq!(warned(feature, "", &env), [""; 0], "{feature}");
    }
}
