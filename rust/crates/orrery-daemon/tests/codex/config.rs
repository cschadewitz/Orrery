//! Setting and checking Codex's config (#1160):
//!
//! - with a plain user config, the session runs a prompt and reports Orrery's settings as coming
//!   from the session flags;
//! - a user `config.toml` that sets another approval policy, adds an MCP server or a hook is
//!   refused with the setting named, before any thread starts;
//! - a profile with the project untrusted stays byte-for-byte unchanged through a workspace-write
//!   session that runs and through one that is refused (Codex records a project as trusted when
//!   `thread/start` names its cwd, so Orrery does not name it);
//! - a project `.codex/config.toml` that sets another reviewer is refused once the user trusts
//!   the project, and is not in force before.
//!
//! From packages/cli/test/codex-app-server-config-real-1160.test.ts.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::OrreryError;
use orrery_codex::codex_app_server_config::{CodexConfigLayer, CodexConfigLayerType, CodexVerifiedConfig};
use orrery_codex::codex_app_server_session::open_codex_app_server_session;
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::AgentSession;
use orrery_js::json::json;
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;

use crate::support::model::{script, shell};
use crate::support::{Place, assert_contains, failure, open, prompt, real};

const PROFILE: &str = "codex-home/config.toml";
const PROJECT_CONFIG: &str = "work/.codex/config.toml";
const ANOTHER_REVIEWER: &str = "approvals_reviewer = \"auto_review\"\n";

/// A session, and what Orrery verified of Codex's config as it opened.
async fn verified(place: &Place) -> (Rc<dyn AgentSession>, CodexVerifiedConfig) {
    let seen = Rc::new(RefCell::new(None));
    let kept = seen.clone();
    let mut options = place.options();
    options.on_verified_config = Some(Rc::new(move |config| *kept.borrow_mut() = Some(config.clone())));
    let session = open(options).await;
    let config = seen.take().expect("a verified config");
    (session, config)
}

async fn refusal(place: &Place) -> OrreryError {
    failure(open_codex_app_server_session(place.options()).await)
}

#[test]
fn runs_with_orrerys_settings_from_the_session_flags() {
    real(120, async {
        let place = Place::new().await;
        let (session, config) = verified(&place).await;
        assert_includes(
            &config,
            json!({
                "approvalPolicy": "on-request",
                "approvalsReviewer": "user",
                "sandbox": "workspace-write",
                "origins": {
                    "approval_policy": "sessionFlags",
                    "approvals_reviewer": "sessionFlags",
                    "sandbox_mode": "sessionFlags",
                },
                "requirements": false,
            }),
        );
        assert_eq!(
            config.layers[0],
            CodexConfigLayer {
                kind: CodexConfigLayerType::SessionFlags,
                enabled: true,
            }
        );
        assert_eq!(prompt(&session, &script(&[])).await.stop_reason, StopReason::EndTurn);
        session.close().await.expect("a close");
    });
}

#[test]
fn refuses_a_user_config_toml_that_sets_another_approval_policy_adds_an_mcp_server_or_a_hook() {
    real(120, async {
        let place = Place::new().await;
        place.configure(&["approval_policy = \"never\""], &[]);
        let error = refusal(&place).await;
        assert_eq!(error.code().as_str(), "NOT_SUPPORTED");
        assert_contains(
            error.message(),
            &format!(
                "the user config.toml ({}) sets approval_policy = \"never\"",
                place.path(PROFILE)
            ),
        );

        place.configure(
            &[],
            &[
                "[mcp_servers.extra]",
                "command = \"echo\"",
                "env = { TOKEN = \"sk-orrery-1160-mcp\" }",
            ],
        );
        let error = refusal(&place).await;
        assert_contains(error.message(), "Codex's config adds the MCP server extra");
        assert!(!error.message().contains("sk-orrery-1160-mcp"));

        place.configure(
            &[],
            &[
                "[[hooks.PreToolUse]]",
                "matcher = \"Bash\"",
                "[[hooks.PreToolUse.hooks]]",
                "type = \"command\"",
                "command = \"true\"",
            ],
        );
        let error = refusal(&place).await;
        assert_contains(error.message(), "Codex would run the hook preToolUse (user)");
    });
}

#[test]
fn leaves_an_untrusted_profile_unchanged_whether_the_session_runs_or_is_refused() {
    real(120, async {
        let place = Place::new().await;
        // A project config that is not in force, since nothing has trusted the project.
        place.write(PROJECT_CONFIG, ANOTHER_REVIEWER);
        let before = place.read(PROFILE);
        let (session, config) = verified(&place).await;
        let project = CodexConfigLayer {
            kind: CodexConfigLayerType::Project,
            enabled: false,
        };
        assert!(config.layers.contains(&project), "{:?}", config.layers);
        let made = prompt(&session, &script(&[shell("echo orrery-1160 > made.txt")])).await;
        assert_eq!(made.stop_reason, StopReason::EndTurn);
        assert_eq!(place.read("work/made.txt"), "orrery-1160\n");
        session.close().await.expect("a close");
        assert_eq!(place.read(PROFILE), before);

        place.configure(&[], &["[mcp_servers.extra]", "command = \"echo\""]);
        let before = place.read(PROFILE);
        let error = refusal(&place).await;
        assert_contains(error.message(), "Codex's config adds the MCP server extra");
        assert_eq!(place.read(PROFILE), before);
    });
}

#[test]
fn refuses_a_project_config_that_sets_another_reviewer_when_the_user_has_trusted_the_project() {
    real(120, async {
        let place = Place::new().await;
        place.write(PROJECT_CONFIG, ANOTHER_REVIEWER);
        let project = format!("[projects.\"{}\"]", place.path("work"));
        place.configure(&[], &[&project, "trust_level = \"trusted\""]);
        let error = refusal(&place).await;
        assert_contains(
            error.message(),
            &format!(
                "the project config in {} sets approvals_reviewer = \"auto_review\"",
                place.path("work/.codex")
            ),
        );
    });
}
