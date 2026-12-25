//! What an actor's coordinator is offered now, and whether an actor may still have a tool called.

use orrery_auth::Permission;
use orrery_base::{Json, OrreryError, Result, json};
use orrery_js::date;
use orrery_model::{
    COORDINATOR_MANDATE_REQUEST_SCHEMA, COORDINATOR_MANDATE_TOOLS, COORDINATOR_REQUEST_MANDATE_TOOL,
    CoordinatorActionEffect, CoordinatorMandateRequest, MutationActor, RUN_ONE_OFF_WORKFLOW_TOOL,
};
use orrery_protocol::linked_daemons::linked_daemons_of;
use orrery_protocol::{
    COORDINATOR_LIST_DAEMONS_DESCRIPTION, CoordinatorDaemonView, CoordinatorDaemonViewProtocol,
    CoordinatorDaemonsListResult, CoordinatorToolEffect, CoordinatorToolView, LinkedDaemonView, OPERATOR_TOOLS,
    OperatorDiscovery, OperatorOperation, OperatorToolAudience, OperatorToolDefinition, OperatorToolDraftApproval,
    OperatorToolEffect, UI_OWNER_ONLY_METHODS, UI_VIEWS_SAVE_METHOD, discovered_operations, ui_proposal_offered,
};
use orrery_schema::Parse;

use super::grants::{
    COORDINATOR_SCOPED_READ_GRANTS, COORDINATOR_WITHHELD_READS, scoped_grants, within_actions, within_coordinator_reads,
};
use super::helpers::{args_bytes, error_code};
use super::inputs::input_schema;
use super::routing::{is_first_use, routed_daemon_of};
use super::types::*;
use super::{CoordinatorGateway, MAX_ARGS_BYTES};
use crate::memory::{CoordinatorMemoryPolicy, CoordinatorMemoryTool};
use crate::one_off::{CoordinatorOneOffPolicy, CoordinatorOneOffTool};
use crate::schemas;
use crate::views::proposes_view;
use crate::watches::watch_tool_views;

/// This daemon's own row, as the coordinator lists it.
fn daemon_here(discovery: &OperatorDiscovery, tools: Vec<String>) -> Vec<CoordinatorDaemonView> {
    let rows = linked_daemons_of(discovery).daemons.into_iter();
    let row = |row: LinkedDaemonView| CoordinatorDaemonView {
        id: row.id,
        name: "This daemon".to_owned(),
        link: row.link,
        reachable: row.reachable,
        last_heard_at: row.last_heard_at,
        checked_at: Some(discovery.as_of.clone()),
        target: Some(row.target),
        protocol: Some(CoordinatorDaemonViewProtocol {
            major: row.protocol.major,
            minor: row.protocol.minor,
        }),
        orrery_version: Some(row.orrery_version),
        credential_expires_at: None,
        tools: tools.clone(),
        problem: None,
    };
    rows.map(row).collect()
}

/// The effect of a tool as the coordinator's tool list has it.
fn view_effect(effect: OperatorToolEffect) -> CoordinatorToolEffect {
    match effect {
        OperatorToolEffect::Read => CoordinatorToolEffect::Read,
        OperatorToolEffect::Message => CoordinatorToolEffect::Message,
        OperatorToolEffect::Mutate => CoordinatorToolEffect::Mutate,
        OperatorToolEffect::Run => CoordinatorToolEffect::Run,
    }
}

/// Whether the coordinator is among those the tool may be offered to.
pub(super) fn for_coordinator(tool: &OperatorToolDefinition) -> bool {
    matches!(
        tool.audience,
        OperatorToolAudience::All | OperatorToolAudience::Coordinator
    )
}

impl CoordinatorGateway {
    fn approvals(&self) -> Option<CoordinatorApprovals> {
        self.options.approvals.as_ref().and_then(|approvals| approvals())
    }

    pub(super) fn read_allowed(&self) -> bool {
        self.approvals()
            .is_none_or(|approvals| approvals.read == ReadApproval::Allow)
    }

    /// The `coordinator.approvals` policy as the memory tools read it, asked afresh at each check.
    pub(super) fn memory_policy(&self) -> CoordinatorMemoryPolicy {
        let approvals = self.approvals().unwrap_or_default();
        CoordinatorMemoryPolicy {
            reads: approvals.read == ReadApproval::Allow,
            // Fail closed: only the `ask` policy (the default) lets a coordinator propose a change.
            mutations: approvals.mutate.unwrap_or(ActionApproval::Ask) == ActionApproval::Ask,
        }
    }

    /// The `coordinator.approvals` policy as the one-off workflow tools read it (#2445).
    pub(super) fn one_off_policy(&self) -> CoordinatorOneOffPolicy {
        CoordinatorOneOffPolicy {
            reads: self.read_allowed(),
            runs: self.asks(OperatorToolEffect::Run),
        }
    }

    /// Whether the approvals in force offer `effect` as an action: only an explicit `ask`.
    pub(super) fn asks(&self, effect: OperatorToolEffect) -> bool {
        let approvals = self.approvals().unwrap_or_default();
        let class = match effect {
            OperatorToolEffect::Read => None,
            OperatorToolEffect::Message => approvals.message,
            OperatorToolEffect::Mutate => approvals.mutate,
            OperatorToolEffect::Run => approvals.run,
        };
        class == Some(ActionApproval::Ask)
    }

    /// Whether this daemon makes approved calls and `actor` may make `method` now.
    pub(super) fn may_act(&self, actor: &MutationActor, method: &str) -> bool {
        self.options.execute.is_some() && self.options.may_act.as_ref().is_some_and(|may| may(actor, method))
    }

    pub(super) async fn invoke(
        &self,
        actor: &MutationActor,
        method: &str,
        params: Json,
        thread: Option<&str>,
        grants: &'static [Permission],
    ) -> Result<Json> {
        (self.options.invoke)(CoordinatorInvocation {
            actor: actor.clone(),
            method: method.to_owned(),
            params,
            thread: thread.map(str::to_owned),
            grants,
        })
        .await
    }

    /// What `actor`, narrowed, may discover now; `None` when this daemon offers no operator reads.
    pub(super) async fn discover(&self, actor: &MutationActor) -> Result<Option<OperatorDiscovery>> {
        match self.invoke(actor, "operator.discover", json!({}), None, &[]).await {
            Ok(raw) => Ok(OperatorDiscovery::parse(&raw).ok()),
            // No operator reads on this daemon (a loopback or store-less one): no tools, not a failure.
            Err(error) if matches!(error_code(&error).as_str(), "PROTOCOL_METHOD" | "NOT_SUPPORTED") => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// What `actor` may discover with the coordinator's reads and every scoped read's grant
    /// (`COORDINATOR_SCOPED_READ_GRANTS`), never more than they hold: used only to offer the scoped
    /// reads, never answered to the agent. `None` when reads are not allowed, or with no
    /// current-credential check to deliver a scoped read under (fail closed).
    pub(super) async fn discover_scoped(&self, actor: &MutationActor) -> Option<OperatorDiscovery> {
        if !self.read_allowed() || self.options.current.is_none() {
            return None;
        }
        let raw = self
            .invoke(
                actor,
                "operator.discover",
                json!({}),
                None,
                COORDINATOR_SCOPED_READ_GRANTS,
            )
            .await;
        OperatorDiscovery::parse(&raw.ok()?).ok()
    }

    /// Whether the draft tools are offered to `actor` now (#1891): `get_workflow_draft` is offered only
    /// beside them, since it reads only a draft one of their approvals covers.
    fn drafts_offered(&self, actor: &MutationActor) -> bool {
        OPERATOR_TOOLS
            .iter()
            .find(|tool| tool.operation == OperatorOperation::OpenWorkflowDraft)
            .is_some_and(|open| self.may_cover(actor, open))
    }

    /// Whether `propose_ui_view` may be offered to `actor` (#1974), given what they may discover,
    /// narrowed (`methods`): discovery lists the views they would revise (`ui.views.list`, so the
    /// `agent-ui` flag is on and they hold `ui.read`), they could approve a save as an action now, and
    /// the call is a proposer's: the narrowed person holds no `ui.manage`, so `ui_proposal_offered`
    /// holds of what they may call. The narrowed discovery never lists `ui.views.save` itself, since
    /// `ui.propose` is an action's permission and never a read's; whether the approver may save is
    /// `may_act`, which also asks that this daemon answers the method.
    fn views_offered(&self, actor: &MutationActor, methods: &[String]) -> bool {
        let may_save = self
            .options
            .may_act
            .as_ref()
            .is_some_and(|may| may(actor, UI_VIEWS_SAVE_METHOD));
        if !methods.iter().any(|method| method == "ui.views.list") || !may_save {
            return false;
        }
        let mut methods: Vec<&str> = methods.iter().map(String::as_str).collect();
        methods.push(UI_VIEWS_SAVE_METHOD);
        ui_proposal_offered(&methods)
    }

    /// The registry tools `actor` is offered. `scoped` is the offer-time discovery with the scoped
    /// reads' grants ([`Self::discover_scoped`]); without it none of those is offered.
    pub(super) fn offered(
        &self,
        discovery: Option<&OperatorDiscovery>,
        actor: &MutationActor,
        scoped: Option<&OperatorDiscovery>,
    ) -> Vec<&'static OperatorToolDefinition> {
        let Some(discovery) = discovery else {
            return Vec::new();
        };
        let reads = self.read_allowed();
        let listed = |discovery: &OperatorDiscovery, tool: &OperatorToolDefinition| {
            discovered_operations(discovery)
                .iter()
                .any(|method| method == tool.method())
                && tool
                    .collection
                    .is_none_or(|collection| discovery.collections.iter().any(|listed| listed == collection.as_str()))
        };
        OPERATOR_TOOLS
            .iter()
            .filter(|tool| {
                // A person's own decision about a view is never the coordinator's, whatever the registry holds.
                if !for_coordinator(tool) || UI_OWNER_ONLY_METHODS.contains(&tool.method()) {
                    return false;
                }
                if tool.effect == OperatorToolEffect::Read {
                    if !reads {
                        return false;
                    }
                    if within_coordinator_reads(tool) {
                        return listed(discovery, tool);
                    }
                    // A scoped read: the person's own grant, as their credential holds it now (discovery
                    // is made under the narrowed reads plus the scoped grants, intersected with the
                    // person's).
                    let (Some(grants), Some(scoped)) = (scoped_grants(tool), scoped) else {
                        return false;
                    };
                    if COORDINATOR_WITHHELD_READS.iter().any(|(name, _)| *name == tool.name)
                        || (tool.operation == OperatorOperation::WorkflowDraft && !self.drafts_offered(actor))
                    {
                        return false;
                    }
                    return listed(scoped, tool)
                        && self
                            .options
                            .current
                            .as_ref()
                            .is_some_and(|current| current(actor, tool.method(), grants));
                }
                // A view proposal (#1974) only where discovery lists the person's views (`agent-ui` on)
                // and the call is a proposer's: the person, narrowed, may save and manage nothing.
                if proposes_view(tool.operation.as_str())
                    && !self.views_offered(actor, discovered_operations(discovery))
                {
                    return false;
                }
                // A change is offered only as an action the owner could approve now.
                self.may_cover(actor, tool)
            })
            .collect()
    }

    /// Whether `tool` may be made as `actor` now, synchronously: it changes something, its class is
    /// offered as an action by the approvals in force, and `actor`'s current credential holds
    /// `coordinator.use` and the method's permission. Asked again at the effect boundary.
    pub(super) fn may_cover(&self, actor: &MutationActor, tool: &OperatorToolDefinition) -> bool {
        tool.effect != OperatorToolEffect::Read
            && self.asks(tool.effect)
            && within_actions(tool)
            && self.may_act(actor, tool.method())
    }

    /// Whether `actor` may decide an action of the tool now: the tool changes something, its class is
    /// offered as an action, and `actor`'s current credential holds `coordinator.use` and the method's
    /// permission. Synchronous and read-only; the call itself checks everything again.
    pub fn may_decide(&self, actor: &MutationActor, tool_name: &str, args: Option<&orrery_base::JsonObject>) -> bool {
        // A mandate request is decided by whoever may be offered it; its scope is checked against the
        // request itself (`mandate_refusal`) at the decision and again at the grant.
        if tool_name == COORDINATOR_REQUEST_MANDATE_TOOL {
            return self.mandates_offered(actor);
        }
        if tool_name == RUN_ONE_OFF_WORKFLOW_TOOL {
            let one_off = self.options.one_off.as_ref();
            return one_off
                .is_some_and(|one_off| one_off.offers(actor, CoordinatorOneOffTool::Run, self.one_off_policy()));
        }
        // Anything on a linked daemon (#1899) is decided only by the person who enrolled its link.
        if let Some(daemon) = routed_daemon_of(args)
            && self.link_refusal(daemon, Some(&actor.principal_id)).is_some()
        {
            return false;
        }
        // A first use of a linked daemon (#1899) is decided by whoever may be asked for one.
        if is_first_use(args) {
            return self.first_use_offered(actor);
        }
        OPERATOR_TOOLS
            .iter()
            .find(|tool| tool.name == tool_name && tool.effect != OperatorToolEffect::Read && for_coordinator(tool))
            // A covered draft tool is never an action of its own: nothing to decide.
            .is_some_and(|tool| {
                tool.draft_approval != Some(OperatorToolDraftApproval::Covered) && self.may_cover(actor, tool)
            })
    }

    /// Whether `actor`'s credential is still in force and, narrowed, may still call `method`: asked
    /// again when a result is about to be handed to the agent. True when no check is configured. A
    /// memory tool asks project memory's own check; `Act` (a covered draft call, #1891) asks the
    /// person's authority to act on `method`.
    pub fn holds(
        &self,
        actor: &MutationActor,
        method: &str,
        authority: AnswerAuthority,
        grants: &[Permission],
    ) -> bool {
        if let Some(tool) = CoordinatorMemoryTool::named(method) {
            return self
                .options
                .memory
                .as_ref()
                .is_some_and(|memory| memory.holds(actor, tool));
        }
        if CoordinatorOneOffTool::named(method).is_some() {
            let one_off = self.options.one_off.as_ref();
            return one_off.is_some_and(|one_off| one_off.holds(actor));
        }
        if authority == AnswerAuthority::Act {
            return self.options.may_act.as_ref().is_some_and(|may| may(actor, method));
        }
        match &self.options.current {
            Some(current) => current(actor, method, grants),
            // A scoped read is delivered only under a check that asks for its grants: fail closed
            // without one.
            None => grants.is_empty(),
        }
    }

    /// The tools `actor`'s coordinator is offered now.
    pub async fn list(&self, actor: &MutationActor) -> Result<Vec<CoordinatorToolView>> {
        let discovery = self.discover(actor).await?;
        let scoped = match &discovery {
            Some(_) => self.discover_scoped(actor).await,
            None => None,
        };
        let mut tools: Vec<CoordinatorToolView> = self
            .offered(discovery.as_ref(), actor, scoped.as_ref())
            .into_iter()
            .map(|tool| CoordinatorToolView {
                name: tool.name.to_owned(),
                // The coordinator's `list_daemons` lists its linked daemons too (#1898); the outside MCP
                // tool keeps its own words.
                description: if tool.operation == OperatorOperation::Daemons {
                    COORDINATOR_LIST_DAEMONS_DESCRIPTION.to_owned()
                } else {
                    tool.description.to_owned()
                },
                effect: view_effect(tool.effect),
                input_schema: input_schema(tool, self.options.linked.is_some()),
            })
            .collect();
        if self.mandates_offered(actor) {
            tools.push(CoordinatorToolView {
                name: COORDINATOR_REQUEST_MANDATE_TOOL.to_owned(),
                description: REQUEST_MANDATE_DESCRIPTION.to_owned(),
                effect: CoordinatorToolEffect::Run,
                input_schema: schemas::input_json_schema(&COORDINATOR_MANDATE_REQUEST_SCHEMA),
            });
        }
        if self.watches_offered(actor) {
            tools.extend(watch_tool_views(self.options.linked.is_some()));
        }
        if let Some(one_off) = &self.options.one_off {
            tools.extend(one_off.tools(actor, self.one_off_policy()));
        }
        tools.extend(self.memory_tools(actor));
        Ok(tools)
    }

    fn memory_tools(&self, actor: &MutationActor) -> Vec<CoordinatorToolView> {
        let memory = self.options.memory.as_ref();
        memory
            .map(|memory| memory.tools(actor, self.memory_policy()))
            .unwrap_or_default()
    }

    /// The daemons `actor`'s coordinator can reach (#1898): this one, as `actor` narrowed discovers it,
    /// with the tools it offers `actor` now; then each linked daemon. A linked daemon's answers were
    /// checked and reduced to data where it was probed (`LinkedDaemons`).
    pub async fn daemons(&self, actor: &MutationActor) -> Result<CoordinatorDaemonsListResult> {
        let Some(discovery) = self.discover(actor).await? else {
            return Err(OrreryError::new(
                "NOT_SUPPORTED",
                "this daemon offers no operator reads, so the coordinator reaches nothing",
            ));
        };
        self.daemons_from(actor, &discovery).await
    }

    pub(super) async fn daemons_from(
        &self,
        actor: &MutationActor,
        discovery: &OperatorDiscovery,
    ) -> Result<CoordinatorDaemonsListResult> {
        let scoped = self.discover_scoped(actor).await;
        let offered = self.offered(Some(discovery), actor, scoped.as_ref());
        let mut tools: Vec<String> = offered.into_iter().map(|tool| tool.name.to_owned()).collect();
        tools.extend(self.memory_tools(actor).into_iter().map(|tool| tool.name));
        let mut daemons = daemon_here(discovery, tools);
        if let Some(linked) = &self.options.linked_daemons {
            daemons.extend(linked(actor.clone()).await?);
        }
        Ok(CoordinatorDaemonsListResult {
            daemons,
            as_of: date::now_iso(),
        })
    }

    // ------------------------------------------------------------------------------- mandates

    /// `coordinator.mandates` as it stands now; `None` when mandates are off.
    pub fn mandate_limits(&self) -> Option<CoordinatorMandateLimits> {
        self.options.mandates.as_ref()?().filter(|limits| limits.max_actions > 0)
    }

    /// Whether `actor` is offered `request_mandate` now: mandates are on and at least one tool a
    /// mandate can cover is one they could approve as an action now.
    pub fn mandates_offered(&self, actor: &MutationActor) -> bool {
        self.mandate_limits().is_some()
            && COORDINATOR_MANDATE_TOOLS
                .iter()
                .any(|tool| self.may_decide(actor, tool, None))
    }

    /// Whether `actor` may be granted (or may ask for) exactly `request` now: it parses, fits the
    /// limits in force, and names only tools `actor` could approve as actions now. The reason when not.
    pub fn mandate_refusal(&self, actor: &MutationActor, request: &Json) -> Option<MandateRefusal> {
        let refuse = |reason, message| Some(MandateRefusal { reason, message });
        let Ok(request) = CoordinatorMandateRequest::parse(request) else {
            return refuse(
                MandateRefusalReason::Invalid,
                "the mandate request does not fit request_mandate's input schema".to_owned(),
            );
        };
        if let Some(over) = mandate_over_limits(&request, self.mandate_limits()) {
            return refuse(MandateRefusalReason::Limits, over);
        }
        let tool = request
            .tools
            .iter()
            .find(|tool| !self.may_decide(actor, tool.as_str(), None))?;
        refuse(
            MandateRefusalReason::Authority,
            format!("the person cannot approve {tool} through the coordinator now"),
        )
    }

    /// Whether a mandate's `approver` may still have `tool` made now: mandates are on, and the tool is
    /// one they could approve as a card now (offered by the approvals in force, within the
    /// coordinator's actions, and their credential as it stands, still theirs, holds `coordinator.use`
    /// and the method's permission). Synchronous; the call itself checks everything again at its
    /// dispatch.
    pub fn may_use_mandate(&self, approver: &MutationActor, tool: &str) -> bool {
        self.mandate_limits().is_some()
            && COORDINATOR_MANDATE_TOOLS.contains(&tool)
            && self.may_decide(approver, tool, None)
    }

    /// A `request_mandate` call: checked, then gated as an action. Never made here.
    pub(super) fn request_mandate(&self, actor: &MutationActor, args: &Json) -> GatewayCall {
        if !self.mandates_offered(actor) {
            return GatewayAnswer::denied(
                "NOT_SUPPORTED",
                format!("the coordinator offers no tool {COORDINATOR_REQUEST_MANDATE_TOOL}"),
            )
            .into();
        }
        if args_bytes(args) > MAX_ARGS_BYTES {
            return GatewayAnswer::error("PROTOCOL_MESSAGE", "the arguments exceed 64 KiB").into();
        }
        let none = json!({});
        let args = if args.is_null() { &none } else { args };
        let Ok(request) = CoordinatorMandateRequest::parse(args) else {
            return invalid_arguments().into();
        };
        if let Some(refusal) = self.mandate_refusal(actor, args) {
            return GatewayAnswer::denied("AUTH_FORBIDDEN", refusal.message).into();
        }
        GatedCall {
            tool: COORDINATOR_REQUEST_MANDATE_TOOL.to_owned(),
            effect: mandate_effect(&request),
            method: COORDINATOR_REQUEST_MANDATE_TOOL.to_owned(),
            args: None,
            daemon: None,
        }
        .into()
    }
}

/// The furthest-reaching class of the tools a mandate would cover.
fn mandate_effect(request: &CoordinatorMandateRequest) -> CoordinatorActionEffect {
    let rank = |effect: &CoordinatorActionEffect| match effect {
        CoordinatorActionEffect::Message => 0,
        CoordinatorActionEffect::Mutate => 1,
        CoordinatorActionEffect::Run => 2,
    };
    request
        .tools
        .iter()
        .filter_map(|name| OPERATOR_TOOLS.iter().find(|tool| tool.name == name.as_str()))
        .filter_map(|tool| action_effect(tool.effect))
        .max_by_key(rank)
        .unwrap_or(CoordinatorActionEffect::Message)
}

/// The refusal of arguments that do not fit the tool's schema.
pub(super) fn invalid_arguments() -> GatewayAnswer {
    GatewayAnswer::error(
        "PROTOCOL_MESSAGE",
        "invalid arguments; consult this tool's input schema",
    )
}
