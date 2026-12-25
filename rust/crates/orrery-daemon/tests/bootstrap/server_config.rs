//! The operator config that a new managed server gets from tools/deploy/orrery-server-setup.py (#881) must
//! start the daemon as written: a fresh server has no agents yet. From
//! packages/cli/test/server-setup-config.test.ts.

use orrery_js::json::parse;
use orrery_testkit::{TempWorkspace, repository};
use pretty_assertions::assert_eq;

use crate::program::{Served, program, refusal};
use crate::text;

/// `SERVER_CONFIG` from the setup script: its adjacent Python string literals, joined.
fn server_config() -> String {
    let script = repository().join("tools/deploy/orrery-server-setup.py");
    // A CRLF checkout (core.autocrlf on Windows) must parse the same as LF.
    let script = std::fs::read_to_string(script).unwrap().replace("\r\n", "\n");
    let (_, block) = script.split_once("\nSERVER_CONFIG = (\n").expect("SERVER_CONFIG");
    let (block, _) = block.split_once("\n)\n").expect("its end");
    let lines = block.lines().map(|line| parse(line.trim_start()).unwrap());
    lines.map(|line| line.as_str().unwrap().to_owned()).collect()
}

#[test]
fn starts_the_daemon_on_the_config_a_new_server_is_given_with_no_agents() {
    // The release this checkout would be: its shipped workflows and templates.
    let release = text(repository());
    let config = server_config();
    let workspace = TempWorkspace::with_config(&config);
    let served = Served::start(&workspace, &[("ORRERY_RELEASE", &release)]);
    assert!(served.hello()["orreryVersion"].is_string());
    served.stopped();

    // The line the config suggests for later is refused until agents exist: why it is a comment.
    let mut comments = config.lines().filter_map(|line| line.strip_prefix('#'));
    let suggested = comments.find(|line| line.trim_start().starts_with("workflows: "));
    let suggested = suggested.unwrap().trim_start();
    assert_eq!(suggested, "workflows: ['${ORRERY_RELEASE}/workflows/**/*.yaml']");
    let config = config.replacen("workflows: []", suggested, 1);
    let workspace = TempWorkspace::with_config(&config);
    let home = TempWorkspace::new();
    let error = refusal(
        program(&home, &["serve", "--port", "0"])
            .current_dir(workspace.path())
            .env("ORRERY_RELEASE", &release),
    );
    assert!(error.contains("error [WORKFLOW_INVALID]: "), "{error}");
}
