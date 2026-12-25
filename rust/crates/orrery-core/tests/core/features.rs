//! packages/core/test/features.test.ts

use orrery_core::config::parse_orrery_config;
use orrery_core::features::{
    FEATURES, FeatureContext, FeatureFlag, FeatureRegistry, FeatureStage, OptIns, experimental_opt_ins,
    experimental_warnings_turned_on, feature_choice, feature_enabled, feature_enabled_by_env, feature_enabled_in,
    feature_turn_on, feature_warning, features_at, only_features,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const PLANNER: FeatureFlag = FeatureFlag {
    name: "planner-v2",
    stage: FeatureStage::Incubating,
    issue: 1,
    summary: "the new planner",
    warning: None,
};
const JUDGE: FeatureFlag = FeatureFlag {
    name: "remote-judge",
    stage: FeatureStage::Experimental,
    issue: 2,
    summary: "a remote judge",
    ..PLANNER
};
const COUNTS: FeatureFlag = FeatureFlag {
    name: "live-counts",
    stage: FeatureStage::Stable,
    issue: 3,
    summary: "live counts",
    ..PLANNER
};

type Env<'a> = &'a [(&'a str, &'a str)];
const NONE: Env<'static> = &[];
const INCUBATING_ALL: Env<'static> = &[("ORRERY_INCUBATING", "all")];

fn opt_ins(names: &[(&str, bool)]) -> OptIns {
    names.iter().map(|(name, on)| ((*name).to_owned(), *on)).collect()
}

/// Calls `check` with a context of `env` and `opt_ins`.
fn within<T>(env: Env<'_>, opt_ins: Option<&OptIns>, check: impl FnOnce(&FeatureContext<'_>) -> T) -> T {
    let read = |name: &str| {
        env.iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| (*value).to_owned())
    };
    check(&FeatureContext {
        env: Some(&read),
        opt_ins,
    })
}

fn on(name: &str, env: Env<'_>) -> bool {
    within(env, None, |context| feature_enabled_in(name, context))
}

fn on_by_opt_in(name: &str) -> bool {
    within(NONE, Some(&opt_ins(&[(name, true)])), |context| {
        feature_enabled_in(name, context)
    })
}

fn choice(name: &str, own: Option<&OptIns>) -> Option<bool> {
    within(NONE, own, |context| feature_choice(name, context))
}

fn flag(name: &str) -> &'static FeatureFlag {
    FEATURES.iter().find(|flag| flag.name == name).unwrap()
}

fn fixture(name: &str, env: Env<'_>, own: &[(&str, bool)]) -> bool {
    let registry = FeatureRegistry::new(&[PLANNER, JUDGE, COUNTS]).unwrap();
    within(env, Some(&opt_ins(own)), |context| {
        registry.enabled(name, context).unwrap()
    })
}

#[test]
fn keeps_an_incubating_flag_off_unless_orrery_incubating_names_it_or_says_all() {
    assert!(!fixture("planner-v2", NONE, &[]));
    // Configuration cannot reach it: an opt-in is ignored.
    assert!(!fixture("planner-v2", NONE, &[("planner-v2", true)]));
    assert!(fixture(
        "planner-v2",
        &[("ORRERY_INCUBATING", "other, planner-v2")],
        &[]
    ));
    assert!(fixture("planner-v2", INCUBATING_ALL, &[]));
    assert!(!fixture("planner-v2", &[("ORRERY_INCUBATING", "planner")], &[]));
}

#[test]
fn turns_an_experimental_flag_on_by_opt_in_or_orrery_experimental_never_by_orrery_incubating() {
    assert!(!fixture("remote-judge", NONE, &[]));
    assert!(fixture("remote-judge", NONE, &[("remote-judge", true)]));
    assert!(fixture("remote-judge", &[("ORRERY_EXPERIMENTAL", "remote-judge")], &[]));
    assert!(!fixture("remote-judge", INCUBATING_ALL, &[]));
    // `all` belongs to the incubating test switch only: no blanket opt-in to every experiment.
    assert!(!fixture("remote-judge", &[("ORRERY_EXPERIMENTAL", "all")], &[]));
    assert!(!fixture("remote-judge", &[("ORRERY_EXPERIMENTAL", "all,other")], &[]));
}

#[test]
fn keeps_a_stable_flag_on() {
    assert!(fixture("live-counts", NONE, &[]));
}

#[test]
fn refuses_an_unknown_name_so_a_typo_fails_loudly() {
    let registry = FeatureRegistry::new(&[PLANNER]).unwrap();
    let error = registry.enabled("planer-v2", &FeatureContext::default()).unwrap_err();
    assert!(error.message().contains("unknown feature flag \"planer-v2\""));
    assert!(std::panic::catch_unwind(|| feature_turn_on("coordinator-remotes")).is_err());
    assert!(std::panic::catch_unwind(|| feature_choice("tailnet-host", &FeatureContext::default())).is_err());
}

#[test]
fn lists_the_flags_at_a_stage() {
    let registry = FeatureRegistry::new(&[PLANNER, JUDGE, COUNTS]).unwrap();
    let names: Vec<&str> = registry
        .at_stage(FeatureStage::Incubating)
        .iter()
        .map(|flag| flag.name)
        .collect();
    assert_eq!(names, ["planner-v2"]);
}

#[test]
fn refuses_a_malformed_list() {
    for (list, message) in [
        (
            vec![FeatureFlag {
                name: "PlannerV2",
                ..PLANNER
            }],
            "not kebab-case",
        ),
        (vec![PLANNER, PLANNER], "listed twice"),
        (vec![FeatureFlag { issue: 0, ..PLANNER }], "no tracking issue"),
    ] {
        let error = FeatureRegistry::new(&list).unwrap_err();
        assert!(error.message().contains(message), "{error}");
    }
}

#[test]
fn holds_a_well_formed_product_list_in_name_order_with_no_incubating_flag_on_by_default() {
    FeatureRegistry::new(FEATURES).unwrap();
    for flag in features_at(FeatureStage::Incubating) {
        assert!(!on(flag.name, NONE));
    }
    let names: Vec<&str> = FEATURES.iter().map(|flag| flag.name).collect();
    let mut sorted = names.clone();
    sorted.sort_by(|a, b| orrery_js::string::locale_compare(a, b));
    assert_eq!(names, sorted);
}

/// The daemon dashboard (#2020), the two agent drivers (#1132, #1168), peer collaboration (#1853),
/// agent-designed UI (#1978), the coordinator (#1908) and tailnet hosts (#1225).
#[test]
fn keeps_the_experimental_flags_off_until_the_owner_opts_in() {
    for (name, issue) in [
        ("daemon-dashboard", 2002),
        ("claude-agent-sdk", 1153),
        ("codex-app-server", 1189),
        ("peer-collaboration", 1853),
        ("peer-stdio-shim", 1855),
        ("agent-ui", 1963),
        ("coordinator", 1875),
        ("tailnet-hosts", 1225),
    ] {
        assert_eq!(
            (flag(name).stage, flag(name).issue),
            (FeatureStage::Experimental, issue),
            "{name}"
        );
        assert!(!on(name, NONE), "{name}");
        assert!(on_by_opt_in(name), "{name}");
        assert!(on(name, &[("ORRERY_EXPERIMENTAL", name)]), "{name}");
        assert!(!on(name, &[("ORRERY_EXPERIMENTAL", "all")]), "{name}");
        // The incubating switch does not reach it, `all` included.
        assert!(!on(name, &[("ORRERY_INCUBATING", name)]), "{name}");
        assert!(!on(name, INCUBATING_ALL), "{name}");
    }
    assert!(
        !features_at(FeatureStage::Incubating)
            .iter()
            .any(|flag| flag.name == "daemon-dashboard")
    );
}

#[test]
fn says_how_to_turn_a_flag_on() {
    assert_eq!(
        feature_turn_on("daemon-dashboard"),
        "the experimental 'daemon-dashboard' flag: set experimental: { daemon-dashboard: true } in orrery.config.yaml, or ORRERY_EXPERIMENTAL=daemon-dashboard"
    );
    assert_eq!(
        feature_turn_on("coordinator-remote"),
        "the incubating 'coordinator-remote' flag: set ORRERY_INCUBATING=coordinator-remote"
    );
}

#[test]
fn warns_about_what_the_owner_accepts() {
    let dashboard = feature_warning("daemon-dashboard");
    assert!(dashboard.starts_with("The daemon dashboard is experimental."));
    for part in [
        "read-only",
        "on loopback by default",
        "--dashboard-lan or --tailnet-ingress",
        "must sign in, with a credential or with your approval",
        "do not expose it to the public internet by themselves",
        "no port forward, no tunnel, no Tailscale Funnel",
        "cannot detect a plain TCP forward",
    ] {
        assert!(dashboard.contains(part), "{part}");
    }
    assert_eq!(
        feature_warning("claude-agent-sdk"),
        "The Claude Agent SDK integration is not officially approved by Anthropic. Use it at your own risk."
    );
    assert_eq!(feature_warning("codex-app-server"), "");
    assert_eq!(flag("coordinator").warning, None);
    let peers = feature_warning("peer-collaboration");
    assert!(peers.starts_with("Peer collaboration is experimental."));
    assert!(peers.contains("another agent's words") && peers.contains("peers.use"));
    assert!(
        flag("peer-stdio-shim")
            .summary
            .contains("only with `peer-collaboration` on")
    );
    let views = feature_warning("agent-ui");
    assert!(views.contains("only what you may read yourself") && views.contains("coordinator"));
}

#[test]
fn keeps_remote_use_of_the_coordinator_incubating_1902() {
    let name = "coordinator-remote";
    assert_eq!((flag(name).stage, flag(name).issue), (FeatureStage::Incubating, 1902));
    assert!(!on(name, NONE));
    assert!(on(name, &[("ORRERY_INCUBATING", name)]) && on(name, INCUBATING_ALL));
    // Neither the owner's opt-in nor the experimental switch reaches it.
    assert!(!on(name, &[("ORRERY_EXPERIMENTAL", name)]) && !on_by_opt_in(name));
    let _opted_in = only_features(&[name]);
    assert!(!on(name, NONE));
}

#[test]
fn reads_only_booleans_under_the_experimental_section_keeping_an_explicit_off() {
    let section = json!({ "experimental": { "claude-agent-sdk": true, "codex-app-server": false } });
    assert_eq!(
        experimental_opt_ins(&section),
        opt_ins(&[("claude-agent-sdk", true), ("codex-app-server", false)])
    );
    for config in [
        json!({}),
        Value::Null,
        json!({ "experimental": ["claude-agent-sdk"] }),
        json!({ "experimental": { "claude-agent-sdk": "yes" } }),
    ] {
        assert!(experimental_opt_ins(&config).is_empty(), "{config}");
    }
}

#[test]
fn names_the_warned_flags_a_change_turns_on_and_nothing_already_on_or_without_a_warning() {
    let names = |before: &Value, after: &Value| -> Vec<&str> {
        experimental_warnings_turned_on(before, after)
            .iter()
            .map(|flag| flag.name)
            .collect()
    };
    let both = json!({ "experimental": { "claude-agent-sdk": true, "codex-app-server": true } });
    assert_eq!(names(&json!({}), &both), ["claude-agent-sdk"]);
    assert!(names(&both, &both).is_empty());
    assert!(names(&both, &json!({})).is_empty());
    assert!(names(&Value::Null, &json!({ "experimental": { "codex-app-server": true } })).is_empty());
    // Turning both on asks for both warnings, each its own.
    let peers = json!({ "experimental": { "peer-collaboration": true, "peer-stdio-shim": true } });
    assert_eq!(names(&json!({}), &peers), ["peer-collaboration", "peer-stdio-shim"]);
}

#[test]
fn reads_the_processs_opt_ins_when_the_caller_passes_none_and_never_over_the_callers_own() {
    let opted_in = only_features(&["tailnet-hosts"]);
    assert!(on("tailnet-hosts", NONE) && !on("codex-app-server", NONE));
    assert!(!within(NONE, Some(&OptIns::new()), |context| feature_enabled_in(
        "tailnet-hosts",
        context
    )));
    // What the owner said, which a stage never answers for them.
    assert_eq!(choice("tailnet-hosts", None), Some(true));
    assert_eq!(choice("codex-app-server", None), None);
    assert_eq!(
        choice("tailnet-hosts", Some(&opt_ins(&[("tailnet-hosts", false)]))),
        Some(false)
    );
    drop(opted_in);
    assert!(!on("tailnet-hosts", NONE));
    let _incubating = only_features(&["docker-images"]);
    assert!(!on("docker-images", NONE) && !on("tailnet-hosts", NONE));
}

#[test]
fn a_test_can_turn_exactly_some_flags_on_for_its_own_thread() {
    let flags = only_features(&["hooks", "evals"]);
    assert!(feature_enabled("hooks") && feature_enabled("evals"));
    assert!(!feature_enabled("coordinator") && !feature_enabled("session-fork"));
    // Opt-ins do not count before a configuration is read.
    assert!(!feature_enabled_by_env("hooks") && feature_enabled_by_env("evals"));
    std::thread::spawn(|| assert!(!feature_enabled("hooks")))
        .join()
        .unwrap();
    drop(flags);
    assert!(!feature_enabled("hooks"));
}

#[test]
fn accepts_experimental_flags_in_orrery_config_yaml_and_refuses_incubating_or_unknown_names() {
    let parse = |experimental: Value| parse_orrery_config(&json!({ "experimental": experimental }));
    for name in [
        "agent-ui",
        "claude-agent-sdk",
        "coordinator",
        "daemon-dashboard",
        "peer-collaboration",
        "tailnet-hosts",
    ] {
        let config = parse(json!({ name: true })).unwrap();
        assert_eq!(
            config.experimental,
            Some([(name.to_owned(), true)].into_iter().collect())
        );
    }
    assert_eq!(parse_orrery_config(&json!({})).unwrap().experimental, None);
    for (experimental, message) in [
        (json!({ "docker-images": true }), "incubating, not experimental"),
        (json!({ "coordinator-remote": true }), "incubating, not experimental"),
        (json!({ "claude-sdk": true }), "not an experimental feature"),
        (json!({ "claude-agent-sdk": "yes" }), "expected boolean"),
    ] {
        let error = parse(experimental).unwrap_err();
        assert!(error.message().contains(message), "{error}");
    }
}
