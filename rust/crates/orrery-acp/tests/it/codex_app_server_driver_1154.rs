//! An agent with `driver: codex-app-server` (#1154) is not started as an ACP agent.
//!
//! From packages/cli/test/codex-app-server-driver-1154.test.ts, its case about `openAcpSession`.

use std::cell::Cell;
use std::rc::Rc;

use orrery_acp::open_acp_session;
use orrery_base::ErrorCode;
use orrery_contracts::agents::{OpenSessionOptions, SessionMeta};
use orrery_testkit::local;
use serde_json::json;

use crate::common::{Here, agent};

#[test]
fn starts_nothing_for_the_driver_with_session_metadata_or_without() {
    local(async {
        let host = Here::new();
        let asked = Rc::new(Cell::new(false));
        let meta: SessionMeta = Rc::new({
            let asked = asked.clone();
            move |_| {
                asked.set(true);
                Box::pin(async { Ok(None) })
            }
        });
        for session_meta in [None, Some(meta)] {
            let codex = agent(json!({ "id": "codex", "command": "codex", "driver": "codex-app-server" }));
            let mut options = OpenSessionOptions::new(host.clone(), codex, "/w");
            options.session_meta = session_meta;
            let error = open_acp_session(options).await.err().expect("a refusal");
            assert!(error.is(ErrorCode::NotSupported));
            assert!(
                error.message().contains(
                    "driver: codex-app-server, but Orrery's ACP launch would start the Codex CLI as an ACP agent, and \
                     this driver is not ACP"
                ),
                "{error}"
            );
        }
        assert!(host.processes.borrow().is_empty());
        assert!(!asked.get());
    });
}
