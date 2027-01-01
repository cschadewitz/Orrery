//! The host handle's stdio.

use std::rc::Rc;

use orrery_base::child_process::Signal;
use orrery_contracts::acp::{MessageStream, nd_json_stream};
use orrery_contracts::agents::{AgentProcessHandle, ProcessLayer, SpawnAgentOptions};
use orrery_testkit::local;
use serde_json::json;

use crate::codex_session_fixture::*;

async fn waiting_process() -> Rc<dyn AgentProcessHandle> {
    let agent = agent(json!({ "command": "sleep", "args": ["5"] }));
    let options = SpawnAgentOptions {
        cwd: cwd(),
        ..SpawnAgentOptions::default()
    };
    local_host().spawn_agent(&agent, options).await.unwrap()
}

#[test]
fn gives_one_reader_raw_stdio_or_the_acp_stream_never_both() {
    local(async {
        let raw = waiting_process().await;
        assert!(raw.stdio().is_some_and(|stdio| stdio.is_ok()));
        assert_contains(failure(raw.stream()).message(), "already in use as raw stdio");
        raw.kill(Signal::KILL).unwrap();
        let acp = waiting_process().await;
        assert!(acp.stream().is_ok());
        assert_contains(
            failure(acp.stdio().unwrap()).message(),
            "already in use as an ACP stream",
        );
        acp.kill(Signal::KILL).unwrap();
    });
}

/// A handle whose stream is another one.
struct Replaced(Rc<dyn AgentProcessHandle>);

impl ProcessLayer for Replaced {
    fn inner(&self) -> &Rc<dyn AgentProcessHandle> {
        &self.0
    }
    fn stream(&self) -> orrery_base::Result<MessageStream> {
        Ok(nd_json_stream(
            Box::new(tokio::io::sink()),
            Box::new(tokio::io::empty()),
        ))
    }
}

#[test]
fn lets_a_wrapper_replace_the_stream_and_leave_the_handles_stdio_free() {
    local(async {
        let handle = waiting_process().await;
        assert!(AgentProcessHandle::stream(&Replaced(handle.clone())).is_ok());
        assert!(handle.stdio().is_some_and(|stdio| stdio.is_ok()));
        handle.kill(Signal::KILL).unwrap();
    });
}
