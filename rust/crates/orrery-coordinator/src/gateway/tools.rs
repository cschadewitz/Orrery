//! The gateway as the coordinator service sees it.

use async_trait::async_trait;
use orrery_auth::Permission;
use orrery_base::{Json, JsonObject, Result};
use orrery_model::{CoordinatorVia, MutationActor};
use orrery_protocol::{CoordinatorDaemonsListResult, CoordinatorToolView};

use super::CoordinatorGateway;
use super::types::*;
use super::watching::LinkedWatchAsk;
use crate::memory::CoordinatorMemoryCall;

/// What the coordinator service asks of its gateway.
#[async_trait(?Send)]
pub trait CoordinatorTools {
    async fn list(&self, actor: &MutationActor) -> Result<Vec<CoordinatorToolView>>;
    async fn daemons(&self, actor: &MutationActor) -> Result<CoordinatorDaemonsListResult>;
    async fn call(
        &self,
        actor: &MutationActor,
        name: &str,
        args: &Json,
        scope: Option<&CoordinatorCallScope>,
        context: Option<CoordinatorMemoryCall>,
    ) -> GatewayCall;
    async fn execute(
        &self,
        approver: &MutationActor,
        name: &str,
        args: Option<&JsonObject>,
        via: CoordinatorVia,
        due: Due,
    ) -> ExecutedAnswer;
    fn holds(&self, actor: &MutationActor, method: &str, authority: AnswerAuthority, grants: &[Permission]) -> bool;
    fn may_decide(&self, actor: &MutationActor, tool: &str, args: Option<&JsonObject>) -> bool;
    fn mandate_refusal(&self, actor: &MutationActor, request: &Json) -> Option<MandateRefusal>;
    fn may_use_mandate(&self, approver: &MutationActor, tool: &str) -> bool;
    fn carried_on(&self, credential_id: &str) -> String;
    fn owner_in_force(&self, actor: &MutationActor) -> bool;
    fn watches_offered(&self, actor: &MutationActor) -> bool;
    async fn watch_read(&self, actor: &MutationActor, run_id: &str) -> WatchRead;
    fn watch_grant(&self, actor: &MutationActor) -> Option<String>;
    fn watch_grant_holds(&self, actor: &MutationActor, grant: Option<&str>) -> bool;
    fn linked_watch_refusal(
        &self,
        actor: &MutationActor,
        daemon: &str,
        owner: &str,
        grant: Option<&str>,
    ) -> Option<LinkedWatchEnd>;
    async fn linked_watch_read(&self, read: LinkedWatchAsk) -> LinkedWatchRead;
    async fn linked_watch_start(
        &self,
        actor: &MutationActor,
        daemon: &str,
        run_id: &str,
        asked: &JsonObject,
        scope: &CoordinatorCallScope,
    ) -> LinkedWatchStart;
}

#[async_trait(?Send)]
impl CoordinatorTools for CoordinatorGateway {
    async fn list(&self, actor: &MutationActor) -> Result<Vec<CoordinatorToolView>> {
        CoordinatorGateway::list(self, actor).await
    }
    async fn daemons(&self, actor: &MutationActor) -> Result<CoordinatorDaemonsListResult> {
        CoordinatorGateway::daemons(self, actor).await
    }
    async fn call(
        &self,
        actor: &MutationActor,
        name: &str,
        args: &Json,
        scope: Option<&CoordinatorCallScope>,
        context: Option<CoordinatorMemoryCall>,
    ) -> GatewayCall {
        CoordinatorGateway::call(self, actor, name, args, scope, context).await
    }
    async fn execute(
        &self,
        approver: &MutationActor,
        name: &str,
        args: Option<&JsonObject>,
        via: CoordinatorVia,
        due: Due,
    ) -> ExecutedAnswer {
        CoordinatorGateway::execute(self, approver, name, args, via, due).await
    }
    fn holds(&self, actor: &MutationActor, method: &str, authority: AnswerAuthority, grants: &[Permission]) -> bool {
        CoordinatorGateway::holds(self, actor, method, authority, grants)
    }
    fn may_decide(&self, actor: &MutationActor, tool: &str, args: Option<&JsonObject>) -> bool {
        CoordinatorGateway::may_decide(self, actor, tool, args)
    }
    fn mandate_refusal(&self, actor: &MutationActor, request: &Json) -> Option<MandateRefusal> {
        CoordinatorGateway::mandate_refusal(self, actor, request)
    }
    fn may_use_mandate(&self, approver: &MutationActor, tool: &str) -> bool {
        CoordinatorGateway::may_use_mandate(self, approver, tool)
    }
    fn carried_on(&self, credential_id: &str) -> String {
        CoordinatorGateway::carried_on(self, credential_id)
    }
    fn owner_in_force(&self, actor: &MutationActor) -> bool {
        CoordinatorGateway::owner_in_force(self, actor)
    }
    fn watches_offered(&self, actor: &MutationActor) -> bool {
        CoordinatorGateway::watches_offered(self, actor)
    }
    async fn watch_read(&self, actor: &MutationActor, run_id: &str) -> WatchRead {
        CoordinatorGateway::watch_read(self, actor, run_id).await
    }
    fn watch_grant(&self, actor: &MutationActor) -> Option<String> {
        CoordinatorGateway::watch_grant(self, actor)
    }
    fn watch_grant_holds(&self, actor: &MutationActor, grant: Option<&str>) -> bool {
        CoordinatorGateway::watch_grant_holds(self, actor, grant)
    }
    fn linked_watch_refusal(
        &self,
        actor: &MutationActor,
        daemon: &str,
        owner: &str,
        grant: Option<&str>,
    ) -> Option<LinkedWatchEnd> {
        CoordinatorGateway::linked_watch_refusal(self, actor, daemon, owner, grant)
    }
    async fn linked_watch_read(&self, read: LinkedWatchAsk) -> LinkedWatchRead {
        CoordinatorGateway::linked_watch_read(self, read).await
    }
    async fn linked_watch_start(
        &self,
        actor: &MutationActor,
        daemon: &str,
        run_id: &str,
        asked: &JsonObject,
        scope: &CoordinatorCallScope,
    ) -> LinkedWatchStart {
        CoordinatorGateway::linked_watch_start(self, actor, daemon, run_id, asked, scope).await
    }
}
