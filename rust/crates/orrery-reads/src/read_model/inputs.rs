//! `inputs.list`: every open gate and permission ask.

use std::collections::HashMap;
use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_core::events::reduce_run;
use orrery_core::workflow::phone_gate_of;
use orrery_guards::standing_preview::standing_rule_preview;
use orrery_js::json;
use orrery_js::string::locale_compare;
use orrery_model::revision_input::revision_capability_errors;
use orrery_model::{
    GateOption, HumanInputRequest, HumanInputRequestKind, NodeDef, OrreryEvent, OrreryEventPayload as Payload,
    RunCreated, RunState, StepRun, SubworkflowRef, WorkflowDefinition,
};
use orrery_protocol::{
    AgentHostType, AlwaysDecisionDecision, EvalTrialsFilter, InputAgent, InputKind, InputsListParams, InputsListResult,
    LiveDecisionTarget, LiveInputView, LiveInputViewState, OpenInputView, OpenInputViewPhoneGate,
    OpenInputViewStanding,
};
use orrery_run::live_input;
use orrery_run::orchestrator::IncludeRun;
use sha2::{Digest, Sha256};

use super::facts::{facts_from_state, filled};
use super::pass::{Naming, Pass};
use super::views::{artifact_view, elapsed};
use super::{INLINE_WORKFLOW_SEPARATOR, ListScope, ReadModel};
use crate::eval_trials::passes_trial_filter;

/// The revision of a pending input as it was asked (#474): its identity and when it was asked.
/// A request asked again (same id or not) has a new `requestedAt`, so a revision shown before
/// names a question that is no longer the one waiting. Built only from fields the public and the
/// protected projections share, so `inputs.list`, `operator.page` and the writer agree.
///
/// From packages/daemon/src/operator-commands.ts, which is in orrery-control above this crate.
pub fn presentation_revision(request: &HumanInputRequest) -> String {
    let HumanInputRequest {
        run_id, step_run_id, ..
    } = request;
    asked_revision(
        run_id,
        step_run_id,
        &request.id,
        request.kind.as_str(),
        &request.requested_at,
    )
}

/// [`presentation_revision`] of a request that is known only from its `human.requested` event.
pub(crate) fn asked_revision(run_id: &str, step_run_id: &str, id: &str, kind: &str, requested_at: &str) -> String {
    let text = json::stringify(&json!(["presentation-v1", run_id, step_run_id, id, kind, requested_at]));
    let digest = hex::encode(Sha256::digest(&*orrery_js::string::to_utf8(&text)));
    format!("pr1_{}", &digest[..40])
}

/// A decision as a page lists it: what names it, and the ids of the options it offers.
pub struct ListedDecision<'a> {
    pub id: &'a str,
    pub run_id: &'a str,
    pub step_run_id: &'a str,
    pub node_id: Option<&'a str>,
    pub options: Vec<&'a str>,
}

/// What the definition a run pinned says of one of its decisions.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InputDeclaration {
    /// The action that only a Request revision may take.
    pub revision_action_id: Option<String>,
    /// The gate as a phone may answer it (#476, protocol 2.172).
    pub phone_gate: Option<OpenInputViewPhoneGate>,
}

fn input_kind(kind: HumanInputRequestKind) -> InputKind {
    match kind {
        HumanInputRequestKind::Decision => InputKind::Decision,
        HumanInputRequestKind::Permission => InputKind::Permission,
        HumanInputRequestKind::Question => InputKind::Question,
    }
}

/// A phone gate's marker (#476, protocol 2.172) for `node_id` of a pinned definition: only for a gate
/// marked `phone: continue-or-stop` that verifies (`phone_gate_of`), whose recorded and listed options
/// are exactly the ones it declares, in order. The workflow id is the run's root id.
fn phone_gate_marker(
    definition: &WorkflowDefinition,
    node_id: &str,
    root_id: &str,
    recorded: &[GateOption],
    listed: &[&str],
) -> Option<OpenInputViewPhoneGate> {
    let gate = phone_gate_of(definition, node_id)?.ok()?;
    let NodeDef::Gate(node) = definition.nodes.get(node_id)? else {
        return None;
    };
    let declared = || node.options.iter().map(|option| option.id.as_str());
    let recorded = recorded.iter().map(|option| option.id.as_str());
    if !recorded.eq(declared()) || !listed.iter().copied().eq(declared()) {
        return None;
    }
    Some(OpenInputViewPhoneGate {
        shape: gate.shape,
        workflow_id: root_id.to_owned(),
        step_name: gate.step_name,
        continue_option_id: gate.continue_option_id,
        stop_option_id: gate.stop_option_id,
    })
}

/// Resolve an inline graph only within the stored root, without any live-definition fallback.
fn stored_input_definition(root: WorkflowDefinition, workflow_id: &str) -> Option<WorkflowDefinition> {
    let mut path = workflow_id.split(INLINE_WORKFLOW_SEPARATOR);
    if path.next() != Some(&root.id) {
        return None;
    }
    let mut graph = None;
    while let Some(id) = path.next() {
        let nodes = graph.map_or(&root.nodes, |graph: &orrery_model::WorkflowGraph| &graph.nodes);
        let body = match nodes.get(id)? {
            NodeDef::Loop(node) => &node.body,
            NodeDef::Parallel(node) => match &node.for_each {
                Some(for_each) => for_each.body.as_ref()?,
                None => node.branches.as_ref()?.get(path.next().unwrap_or(""))?,
            },
            _ => return None,
        };
        let SubworkflowRef::Graph(body) = body else { return None };
        graph = Some(&body.graph);
    }
    let Some(graph) = graph.cloned() else { return Some(root) };
    let mut definition =
        WorkflowDefinition::new(workflow_id.to_owned(), workflow_id.to_owned(), graph.start, graph.nodes);
    definition.version = root.version;
    definition.edges = graph.edges;
    Some(definition)
}

/// A pending decision as its run's log has it.
struct PinnedInput {
    created: OrreryEvent,
    options: Vec<GateOption>,
    step: StepRun,
}

impl PinnedInput {
    fn payload(&self) -> &RunCreated {
        match &self.created.payload {
            Payload::RunCreated(created) => created,
            _ => unreachable!("checked when it was read"),
        }
    }
}

fn unavailable() -> OrreryError {
    OrreryError::new(ErrorCode::RunState, "The pinned input declaration is unavailable")
}

impl ReadModel {
    /// Every open gate and permission ask, longest-waiting first: the attention surface.
    pub async fn inputs_list(&self, params: &InputsListParams, scope: Option<&ListScope>) -> Result<InputsListResult> {
        let pass = self.pass();
        // Store-wide, a hidden run's state is never replayed; under a named visible run, its
        // subtree is what is read, and each gate is still checked on its own run.
        // A named run the scope hides is not read at all: its descendants share its root.
        // Store-wide, what an eval trial asks (#2465) is not somebody's work either, unless asked for.
        let run_id = filled(params.run_id.as_ref());
        let eval_trials = params.eval_trials.unwrap_or(match run_id {
            Some(_) => EvalTrialsFilter::Include,
            None => EvalTrialsFilter::Exclude,
        });
        let (orc, trials, scoped) = (self.orc.clone(), self.trials.clone(), scope.cloned());
        let listed: IncludeRun = Rc::new(move |id: String| {
            let (orc, trials, scoped) = (orc.clone(), trials.clone(), scoped.clone());
            Box::pin(async move {
                if let Some(scope) = &scoped
                    && !scope.visible(&id).await?
                {
                    return Ok(false);
                }
                let trial = trials.has(&*orc.stores().events, &id).await?;
                Ok(passes_trial_filter(eval_trials, trial))
            })
        });
        let pending = match run_id {
            Some(run_id) if listed(run_id.clone()).await? => self.orc.pending_inputs(Some(&run_id), None).await?,
            Some(_) => Vec::new(),
            None => self.orc.pending_inputs(None, Some(listed)).await?,
        };
        if let Some(scope) = scope {
            scope.set_applied();
        }
        let kinds = params.kind.as_deref().unwrap_or_default();
        let mut states: HashMap<String, Rc<RunState>> = HashMap::new();
        let mut inputs = Vec::new();
        for request in pending {
            if !kinds.is_empty() && !kinds.contains(&input_kind(request.kind)) {
                continue;
            }
            if let Some(scope) = scope
                && !scope.visible(&request.run_id).await?
            {
                continue;
            }
            let state = match states.get(&request.run_id) {
                Some(state) => state.clone(),
                None => {
                    let state = Rc::new(self.orc.get_state(&request.run_id).await?);
                    states.insert(request.run_id.clone(), state.clone());
                    state
                }
            };
            inputs.push(self.input_view(&pass, request, &state).await?);
        }
        inputs.sort_by(|a, b| {
            b.waiting_ms
                .cmp(&a.waiting_ms)
                .then_with(|| locale_compare(&a.id, &b.id))
        });
        Ok(InputsListResult {
            waiting: inputs.len() as i64,
            inputs,
            pending_revisions: None,
            as_of: pass.as_of,
        })
    }

    /// Internal restriction projection, never an RPC or a revision capability. The server must
    /// authorize and filter the input first. No protected journal, payload or lease is read.
    /// A legacy run without a recorded pin is deliberately not inferred from current defaults.
    pub async fn input_revision_action_id(&self, input: &OpenInputView) -> Result<Option<String>> {
        Ok(self.input_declaration(input).await?.revision_action_id)
    }

    /// Whether this pending input is a phone gate (#476, protocol 2.172): a durable workflow gate whose
    /// node, in the definition the run pinned, is marked `phone: continue-or-stop` and verifies
    /// (`phone_gate_of`), offered with exactly the two options that definition declares. A run that
    /// pinned no definition (it predates versioning) has no phone gate. As for
    /// [`input_revision_action_id`](Self::input_revision_action_id), the caller authorizes and filters
    /// the input first. Every doubt is `None`, which keeps the gate on the desktop.
    pub async fn input_phone_gate(&self, input: &OpenInputView) -> Option<OpenInputViewPhoneGate> {
        self.input_declaration(input).await.ok()?.phone_gate
    }

    /// Both of the above, from one lookup of the pinned definition: never a second one.
    pub async fn input_declaration(&self, input: &OpenInputView) -> Result<InputDeclaration> {
        if input.kind != InputKind::Decision || input.live.is_some() {
            return Ok(InputDeclaration::default());
        }
        let decision = ListedDecision {
            id: &input.id,
            run_id: &input.run_id,
            step_run_id: &input.step_run_id,
            node_id: input.node_id.as_deref(),
            options: input.options.iter().map(|option| option.id.as_str()).collect(),
        };
        self.declaration(&decision).await
    }

    /// [`input_revision_action_id`](Self::input_revision_action_id) of a decision that no live call waits for.
    pub async fn decision_revision_action_id(&self, input: &ListedDecision<'_>) -> Result<Option<String>> {
        Ok(self.declaration(input).await?.revision_action_id)
    }

    async fn declaration(&self, input: &ListedDecision<'_>) -> Result<InputDeclaration> {
        let before = self.pinned_input(input).await?;
        let created = before.payload();
        if !created.workflow_stored {
            // Legacy agent-origin decisions are not workflow gates. Their recorded node class
            // cannot declare a corrective branch; unpinned gates/decisions remain unavailable.
            if before.step.node_type != "gate" && before.step.node_type != "decision" {
                return Ok(InputDeclaration::default());
            }
            return Err(unavailable());
        }
        let (workflow_id, workflow_version) = (&created.workflow_id, &created.workflow_version);
        let root_id = workflow_id
            .split(INLINE_WORKFLOW_SEPARATOR)
            .next()
            .unwrap_or(workflow_id);
        let root = self.orc.stores().workflows.get(root_id, workflow_version).await?;
        let definition = root
            .filter(|root| root.version == *workflow_version)
            .and_then(|root| stored_input_definition(root, workflow_id))
            .ok_or_else(unavailable)?;
        if let Some(provenance) = &created.provenance
            && (provenance.workflow.id != *workflow_id
                || provenance.workflow.version != *workflow_version
                || provenance.workflow.revision != orrery_core::workflow::workflow_revision(&definition))
        {
            return Err(unavailable());
        }
        let node = definition
            .nodes
            .get(&before.step.node_id)
            .filter(|node| node.r#type() == before.step.node_type)
            .ok_or_else(unavailable)?;
        let revision = match node {
            NodeDef::Gate(node) => node.revision.as_ref(),
            NodeDef::Decision(node) => node.revision.as_ref(),
            _ => None,
        };
        let revision_action_id = revision.map(|revision| revision.action_id.clone());
        if let Some(revision) = revision {
            let listed = input.options.contains(&revision.action_id.as_str());
            let recorded = before.options.iter().any(|option| option.id == revision.action_id);
            let errors =
                revision_capability_errors(&definition.nodes, &definition.edges, &before.step.node_id, revision);
            if !errors.is_empty() || !listed || !recorded {
                return Err(unavailable());
            }
        }
        let phone_gate = phone_gate_marker(
            &definition,
            &before.step.node_id,
            root_id,
            &before.options,
            &input.options,
        );
        let after = self.pinned_input(input).await?;
        if after.created != before.created
            || after.step.node_id != before.step.node_id
            || after.options != before.options
        {
            return Err(unavailable());
        }
        Ok(InputDeclaration {
            revision_action_id,
            phone_gate,
        })
    }

    async fn pinned_input(&self, input: &ListedDecision<'_>) -> Result<PinnedInput> {
        let events = self.orc.stores().events.read(input.run_id).await?;
        let created = events.first().ok_or_else(unavailable)?;
        if !matches!(created.payload, Payload::RunCreated(_)) || created.run_id != input.run_id {
            return Err(unavailable());
        }
        let mut state = reduce_run(&events)?;
        // The row was pending when listed. Retain its restriction if answered concurrently:
        // the scalar says which action is special, never that this request is still writable.
        let request = state.human_inputs.swap_remove(input.id).ok_or_else(unavailable)?;
        let step = state.steps.swap_remove(input.step_run_id).ok_or_else(unavailable)?;
        if request.id != input.id
            || request.run_id != input.run_id
            || request.step_run_id != input.step_run_id
            || request.kind != HumanInputRequestKind::Decision
            || request.live_decision.is_some()
            || step.run_id != input.run_id
            || step.id != input.step_run_id
            || Some(step.node_id.as_str()) != input.node_id
        {
            return Err(unavailable());
        }
        Ok(PinnedInput {
            created: created.clone(),
            options: request.options,
            step,
        })
    }

    async fn input_view(&self, pass: &Pass<'_>, request: HumanInputRequest, state: &RunState) -> Result<OpenInputView> {
        let facts = facts_from_state(state, |_| None);
        let live = match &request.live_decision {
            Some(identity) => {
                let state = if pass.lease_lapsed(&facts.summary).await? {
                    LiveInputViewState::Expired
                } else {
                    let target = live_input::LiveDecisionTarget {
                        identity: identity.clone(),
                        run_id: request.run_id.clone(),
                        step_run_id: request.step_run_id.clone(),
                        request_id: request.id.clone(),
                    };
                    self.orc
                        .live_input()
                        .and_then(|live| LiveInputViewState::parse(live.port().inspect(&target).as_str()))
                        .unwrap_or(LiveInputViewState::OwnerUnavailable)
                };
                let target = LiveDecisionTarget {
                    instance_id: identity.instance_id.clone(),
                    session_id: identity.session_id.clone(),
                    turn_id: identity.turn_id.clone(),
                    invocation_id: identity.invocation_id.clone(),
                    run_id: request.run_id.clone(),
                    step_run_id: request.step_run_id.clone(),
                    request_id: request.id.clone(),
                };
                Some(LiveInputView { target, state })
            }
            None => None,
        };
        let Naming { name, work_item } = pass.naming(&facts.summary).await?;
        let step = state.steps.get(&request.step_run_id);
        // What the asking step had in hand: the artifacts the answer is about.
        let artifacts = step
            .iter()
            .flat_map(|step| &step.input_artifact_ids)
            .filter_map(|id| state.artifacts.get(id))
            .map(artifact_view)
            .collect();
        // Who is blocked (#248). A permission ask always has an agent session on its step - an
        // `ask` reaches a person only through a live one - and a workflow gate never does, so
        // the absence here is the answer rather than a lookup that failed. The transport comes
        // from the registry and not the log, because a host's type is configuration: a log that
        // had frozen a copy of it would be wrong the first time somebody moved the agent.
        let session = pass.agent_session(&request.run_id, &request.step_run_id).await?;
        let agent = session.as_ref().map(|session| InputAgent {
            id: session.agent_id.clone(),
            host_id: session.host_id.clone(),
            host_type: self
                .orc
                .agents()
                .host(&session.host_id)
                .ok()
                .and_then(|host| AgentHostType::parse(host.spec().r#type())),
        });
        // What each "always" would write, bound to this ask and agent (#702). Only with an
        // agent: a rule is written for one, and a preview that named none could not be checked.
        let standing = session.as_ref().and_then(|session| {
            let preview =
                |decision| standing_rule_preview(&request, &state.run.workspace.cwd, &session.agent_id, decision);
            let allow = preview(AlwaysDecisionDecision::Allow);
            let deny = preview(AlwaysDecisionDecision::Deny);
            allow
                .zip(deny)
                .map(|(allow, deny)| OpenInputViewStanding { allow, deny })
        });
        Ok(OpenInputView {
            revision: None,
            revision_action_id: None,
            phone_gate: None,
            // A durable gate's revision as shown (#474); a live ask binds its own exact identity.
            presentation_revision: live.is_none().then(|| presentation_revision(&request)),
            live,
            kind: input_kind(request.kind),
            waiting_ms: elapsed(Some(&request.requested_at), pass.now()).unwrap_or(0),
            id: request.id,
            question: request.question,
            // The whole `GateOption` travels as of protocol 1.4 (#161): the id is what
            // `inputs.answer` sends back, and the label, the consequence clause and the
            // `destructive` flag are what the card is allowed to draw. No mapping - the model's
            // shape *is* the wire's shape here, and anything less let a client answer a question
            // it could not show.
            options: request.options,
            context: request.context,
            run_id: request.run_id,
            run_name: name,
            step_run_id: request.step_run_id,
            node_id: step.map(|step| step.node_id.clone()).filter(|id| !id.is_empty()),
            agent,
            standing,
            work_item,
            requested_at: request.requested_at,
            artifacts,
        })
    }
}
