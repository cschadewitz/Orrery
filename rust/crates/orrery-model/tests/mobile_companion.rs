//! The `mobile-companion` flag (#472): the first case of packages/protocol/test/mobile-contract.test.ts.

use orrery_js::json::json;
use orrery_model::config::parse_orrery_config;
use orrery_model::features::{
    FEATURES, FeatureContext, FeatureStage, feature_enabled_in, feature_turn_on, feature_warning,
};

const FLAG: &str = "mobile-companion";

#[test]
fn is_experimental_against_the_tracking_issue_off_by_default_on_only_by_an_owner_opt_in_with_a_warning() {
    let flag = FEATURES.iter().find(|flag| flag.name == FLAG).unwrap();
    assert_eq!((flag.stage, flag.issue), (FeatureStage::Experimental, 472));
    let enabled = |variable: (&str, &str), opted_in: bool| {
        let read = |name: &str| (name == variable.0).then(|| variable.1.to_owned());
        let opt_ins = opted_in.then(|| (FLAG.to_owned(), true));
        let context = FeatureContext {
            env: Some(&read),
            opt_ins: Some(&opt_ins.into_iter().collect()),
        };
        feature_enabled_in(FLAG, &context)
    };
    assert!(!enabled(("", ""), false));
    assert!(enabled(("ORRERY_EXPERIMENTAL", FLAG), false));
    assert!(enabled(("", ""), true));
    // The incubating switch no longer reaches it, `all` included.
    assert!(!enabled(("ORRERY_INCUBATING", FLAG), false));
    assert!(!enabled(("ORRERY_INCUBATING", "all"), false));
    parse_orrery_config(&json!({ "experimental": { FLAG: true } })).unwrap();
    assert_eq!(
        feature_turn_on(FLAG),
        "the experimental 'mobile-companion' flag: set experimental: { mobile-companion: true } in \
         orrery.config.yaml, or ORRERY_EXPERIMENTAL=mobile-companion"
    );
    // What the owner accepts: what a phone reads, how it gets there, alerts, commands, revocation.
    let warning = feature_warning(FLAG);
    assert!(warning.starts_with("The mobile companion is experimental."));
    for said in [
        // The data promise is narrow: no direct access to the secret store, prompts or configuration,
        // and granted artifact text is passed as written, not scrubbed.
        "does not expose the secret store, prompts or configuration directly",
        "If you grant a phone artifact bodies",
        "not scrubbed and can contain sensitive content",
        "tailnet-https",
        "do not expose that address to the public internet",
        "through Apple or Google",
        "starts read-only",
        "Once you allow commands for it",
        // Only the gates a workflow marks are answered there (the daemon refuses the others: `phone_safe_gate`).
        "phone: continue-or-stop",
        "Every other gate is answered on your desktop",
        "orrery devices revoke",
    ] {
        assert!(warning.contains(said), "{said}");
    }
    for unsaid in [
        "never sent",
        "answers gates",
        "Gate answers are not available from the phone",
    ] {
        assert!(!warning.contains(unsaid), "{unsaid}");
    }
}
