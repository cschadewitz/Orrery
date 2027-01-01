//! packages/core/test/feedback-triggers-config-1852.test.ts: the `feedbackTriggers:` config section
//! (#1852, experimental flag `feedback-triggers`). Absent by default, sealed verify only when written,
//! and toolchain directories a verify command may never read refused from their spelling (the daemon
//! checks each again where it runs).

use orrery_js::json::to_value;
use orrery_model::feedback_triggers::{feedback_scratch_path_issue, feedback_toolchain_path_issue};
use orrery_model::{
    FEEDBACK_TOOLCHAIN_PRIVATE_ROOTS, FEEDBACK_TOOLCHAIN_WHOLE_ROOTS, ORRERY_CONFIG_SCHEMA, OrreryConfig,
};
use orrery_schema::Parse as _;
use serde_json::{Value, json};

/// The path of each issue of a config with this section.
fn issues(section: Value) -> Vec<String> {
    let config = json!({ "feedbackTriggers": section });
    let Err(error) = ORRERY_CONFIG_SCHEMA.safe_parse(&config) else {
        return Vec::new();
    };
    let path = |path: &[orrery_schema::Segment]| path.iter().map(ToString::to_string).collect::<Vec<_>>().join(".");
    error.issues.iter().map(|issue| path(&issue.path)).collect()
}

fn toolchain_issues(toolchain: &[&str]) -> Vec<String> {
    issues(json!({ "verifyIsolation": { "toolchain": toolchain } }))
}

/// The section as a config with it reads.
fn section(config: Value) -> Option<Value> {
    let config = OrreryConfig::parse(&config).unwrap();
    config.feedback_triggers.as_ref().map(to_value)
}

#[test]
fn is_absent_unless_written() {
    assert_eq!(section(json!({})), None);
    assert_eq!(section(json!({ "feedbackTriggers": {} })), Some(json!({})));
}

#[test]
fn takes_toolchain_directories_or_none_beyond_the_systems() {
    for toolchain in [json!(["/opt/node", "/opt/pnpm/9"]), json!([])] {
        let written = json!({ "verifyIsolation": { "toolchain": toolchain } });
        assert_eq!(section(json!({ "feedbackTriggers": written })), Some(written));
    }
}

#[test]
fn names_the_toolchain_explicitly_and_refuses_an_unknown_key() {
    let toolchain = "feedbackTriggers.verifyIsolation.toolchain";
    assert_eq!(issues(json!({ "verifyIsolation": {} })), [toolchain]);
    assert_eq!(
        issues(json!({ "verifyIsolation": { "toolchain": [], "network": true } })),
        ["feedbackTriggers.verifyIsolation"]
    );
    assert_eq!(
        issues(json!({ "verifyIsloation": { "toolchain": [] } })),
        ["feedbackTriggers"]
    );
    assert_eq!(
        issues(json!({ "verifyIsolation": { "toolchain": "/opt/node" } })),
        [toolchain]
    );
}

#[test]
fn refuses_a_directory_a_verify_command_may_never_read() {
    let refused = "/ /opt /usr /usr/local /etc /etc/node /home /home/alice /home/alice/.nvm/versions/node/v24 \
        /root /root/.local /var /var/lib/node /tmp /tmp/node /run /srv /mnt/data /media/usb /usr/local/etc \
        /usr/local/etc/x /proc /sys /dev opt/node /opt/node/ /opt//node /opt/./node /opt/../etc /usr/../etc";
    for path in refused.split_whitespace() {
        assert!(feedback_toolchain_path_issue(path).is_some(), "{path}");
        assert_eq!(
            toolchain_issues(&[path]),
            ["feedbackTriggers.verifyIsolation.toolchain.0"],
            "{path}"
        );
    }
    // Inside a whole root is fine; the daemon checks it is a real directory where it runs.
    for path in ["/opt/node", "/usr/local/node", "/usr/bin", "/nix/store/abc-nodejs-24"] {
        assert_eq!(feedback_toolchain_path_issue(path), None);
    }
    // Every root of each list is refused, and so is a directory inside a private one.
    for root in FEEDBACK_TOOLCHAIN_PRIVATE_ROOTS
        .iter()
        .chain(FEEDBACK_TOOLCHAIN_WHOLE_ROOTS)
    {
        assert!(feedback_toolchain_path_issue(root).is_some(), "{root}");
    }
    for root in FEEDBACK_TOOLCHAIN_PRIVATE_ROOTS {
        assert!(feedback_toolchain_path_issue(&format!("{root}/x")).is_some(), "{root}");
    }
}

#[test]
fn refuses_the_same_directory_twice_and_more_than_sixteen() {
    let toolchain = "feedbackTriggers.verifyIsolation.toolchain";
    assert_eq!(toolchain_issues(&["/opt/node", "/opt/node"]), [toolchain]);
    let many: Vec<String> = (0..17).map(|i| format!("/opt/tool{i}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    assert_eq!(toolchain_issues(&many), [toolchain]);
    assert_eq!(toolchain_issues(&many[..16]), [""; 0]);
}

#[test]
fn takes_scratch_directories_inside_the_work_directory_and_refuses_any_other_path() {
    let of = |scratch: &[&str]| json!({ "verifyIsolation": { "toolchain": [], "scratch": scratch } });
    let written = of(&["node_modules/.vite-temp", "coverage", "packages/app/.cache"]);
    assert_eq!(section(json!({ "feedbackTriggers": written })), Some(written));
    let refused = [
        "", "/", "/tmp", ".", "..", "../x", "a/../b", "./a", "a//b", "a/", ".git", "a/.GIT/b", "a b", "a\\b",
    ];
    for path in refused {
        assert!(feedback_scratch_path_issue(path).is_some(), "{path}");
        assert_eq!(
            issues(of(&[path])),
            ["feedbackTriggers.verifyIsolation.scratch.0"],
            "{path}"
        );
    }
    let listed = ["feedbackTriggers.verifyIsolation.scratch"];
    assert_eq!(issues(of(&["coverage", "coverage"])), listed);
    assert_eq!(issues(of(&["node_modules/.vite", "node_modules"])), listed);
    assert_eq!(issues(of(&["node_modules/.vite", "node_modules/.vite-temp"])), [""; 0]);
    let many: Vec<String> = (0..17).map(|i| format!("s{i}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    assert_eq!(issues(of(&many)), listed);
    assert_eq!(issues(of(&many[..16])), [""; 0]);
}
