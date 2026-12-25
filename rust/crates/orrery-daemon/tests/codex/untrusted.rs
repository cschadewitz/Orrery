//! The approval policy Orrery offers a Codex app-server session (#1269). Codex 0.171.0 refuses
//! `approval_policy = "untrusted"` at startup:
//!
//! - Orrery cannot be asked for `untrusted` itself: the TypeScript refuses such a session before it
//!   starts Codex, and here `CodexThreadPolicy` has no such value;
//! - when Codex exits before the handshake (here, its CODEX_HOME does not exist), Orrery's failure
//!   says it exited and why, with a fixed diagnosis, and repeats nothing Codex printed.
//!
//! (A profile that sets `untrusted` does not stop Codex: Orrery's `-c approval_policy="on-request"`
//! outranks it, and #1160's config check names any layer that sets the policy.)
//!
//! From packages/cli/test/codex-app-server-untrusted-real-1269.test.ts.

use orrery_codex::codex_app_server_session::open_codex_app_server_session;
use orrery_js::json::json;
use orrery_js::regexp;
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;

use crate::support::{Place, WatchedHost, failure, real};

#[test]
fn says_why_when_codex_exits_before_the_handshake() {
    real(30, async {
        let place = Place::new().await;
        let missing = place.path("no-such-codex-home");
        let host = WatchedHost::new();
        let mut options = place.options();
        options.host = host.clone();
        options.agent = place.agent(json!({
            "env": { "CODEX_HOME": missing },
            "permissions": { "default": "ask" },
        }));
        let error = failure(open_codex_app_server_session(options).await);
        assert_eq!(host.started.borrow().len(), 1);
        assert_eq!(error.code().as_str(), "AGENT_TRANSPORT");
        let why = regexp!(
            r"exited with code \d+ before Orrery's handshake finished: CODEX_HOME does not name an existing directory"
        );
        assert!(why.test(error.message()), "{error}");
        assert_includes(
            &error.details(),
            json!({ "reason": "codex-home-missing", "exited": true, "signal": null }),
        );
        assert!(!format!("{error:?}").contains(&missing), "{error:?}");
    });
}
