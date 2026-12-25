//! Remote delegation of an agent with `driver: codex-app-server` (#1154).
//!
//! From packages/cli/test/codex-app-server-driver-1154.test.ts, its case about remote delegation.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Result, json};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_delegation::factory::{DelegationOptions, delegating_session_factory};
use orrery_hosts::LocalHost;
use orrery_model::{AgentDriver, AgentSpec, LocalHost as LocalSpec};
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};
use orrery_schema::Parse;
use orrery_testkit::{TempWorkspace, local};

struct NotAsked;

#[async_trait(?Send)]
impl SessionFactory for NotAsked {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        unreachable!("the base factory was asked")
    }
}

#[test]
fn refuses_a_spec_built_past_the_schema_before_any_dispatch() {
    local(async {
        let work = TempWorkspace::new();
        let dir = work.path().to_str().unwrap();
        let remotes = Rc::new(|| unreachable!("the remotes were read"));
        let factory = delegating_session_factory(Rc::new(NotAsked), DelegationOptions::new(remotes, dir, dir));
        let spec = json!({ "id": "box", "type": "orrery-daemon", "profile": "box", "workflow": "w" });
        let agent = AgentSpec {
            driver: Some(AgentDriver::CodexAppServer),
            ..AgentSpec::parse(&spec).unwrap()
        };
        let host = Rc::new(LocalHost::new(LocalSpec::new("local".to_owned())));
        let opened = factory.open(OpenSessionOptions::new(host, agent, dir), None).await;
        let error = opened.err().expect("a refusal");
        assert!(error.is(ErrorCode::NotSupported));
        assert!(
            error
                .message()
                .contains("driver: codex-app-server, but it is an orrery-daemon agent"),
            "{error}"
        );
    });
}
