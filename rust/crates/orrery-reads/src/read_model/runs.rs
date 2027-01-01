//! `runs.list`, `runs.get`, `runs.events`, `runs.recovery`, `runs.dryRunReport` and `claims.list`.

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use orrery_admission::recovery_preview::{RecoveryPreviewOptions, preview_recovery};
use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_core::events::public_event;
use orrery_engine::dry_run::{dry_run_definition, dry_run_report};
use orrery_js::string::locale_compare;
use orrery_model::{ChildRunLink, RunStatus, StepRun, WorkflowDefinition};
use orrery_protocol::generated::runs::{
    StepViewEffectReview, StepViewEffectReviewDecision, StepViewForkedFrom, StepViewForkedFromPoint, StepViewReusedFrom,
};
use orrery_protocol::{
    ChildRunView, ClaimOwnerView, ClaimView, ClaimsListParams, ClaimsListResult, DisplayStatus, EvalTrialsFilter,
    RunSummaryView, RunsDryRunReportParams, RunsDryRunReportResult, RunsEventsParams, RunsEventsResult, RunsGetParams,
    RunsGetResult, RunsListParams, RunsListParamsDryRuns, RunsListPlace, RunsListResult, RunsRecoveryParams,
    RunsRecoveryResult, SkippedBranchView, SkippedBranchViewReason, StepView, compare_runs_list_order,
    display_status_for_step, is_after_runs_list_cursor, runs_list_cursor,
};
use orrery_store::{EventRange, WorkItemClaim};

use super::facts::{facts_from_state, filled};
use super::pass::{AgentSessionRef, Pass, agent_sessions_by_step};
use super::views::{artifact_view, elapsed, step_run_id_of, traversal_view, view_error, work_item_view};
use super::{INLINE_WORKFLOW_SEPARATOR, ListScope, ReadModel, page, visible_ids};
use crate::eval_trials::passes_trial_filter;

fn place(view: &RunSummaryView) -> RunsListPlace<'_> {
    RunsListPlace {
        created_at: &view.created_at,
        id: &view.id,
    }
}

/// Whether a row read later still passes the filters that can change after a run starts.
fn still_matches(view: &RunSummaryView, params: &RunsListParams) -> bool {
    let status = params.status.as_deref().unwrap_or_default();
    let outcome = params.outcome.as_deref().unwrap_or_default();
    (status.is_empty() || status.contains(&view.status))
        && (outcome.is_empty() || view.outcome.is_some_and(|ended| outcome.contains(&ended)))
}

/// `wanted` is absent, empty or `actual`.
fn asked(wanted: Option<&String>, actual: Option<&String>) -> bool {
    wanted.is_none_or(|wanted| wanted.is_empty() || Some(wanted) == actual)
}

impl ReadModel {
    /// Newest first, filtered, paged. A run whose log has gone missing is skipped, not faked.
    pub async fn runs_list(&self, params: &RunsListParams, scope: Option<&ListScope>) -> Result<RunsListResult> {
        let pass = self.pass();
        let only: Option<HashSet<&String>> = params.run_ids.as_ref().map(|ids| ids.iter().collect());
        let mut ids = self.orc.list_runs().await?;
        ids.retain(|id| only.as_ref().is_none_or(|only| only.contains(id)));
        let ids = visible_ids(ids, scope).await?;
        // `Some(None)` is a time that cannot be read: nothing is on its right side.
        let from = params.created_from.as_deref().map(orrery_js::date::parse);
        let to = params.created_to.as_deref().map(orrery_js::date::parse);
        let mut rows: Vec<RunSummaryView> = Vec::new();
        let named = only.is_some() || params.parent_run_id.as_ref().is_some_and(|id| !id.is_empty());
        // A dry run is never work (#183): listed only when asked, or when the call names its runs.
        let dry_runs = params.dry_runs.unwrap_or(if named {
            RunsListParamsDryRuns::Include
        } else {
            RunsListParamsDryRuns::Exclude
        });
        // Nor is an eval trial (#2465): the same defaults.
        let eval_trials = params.eval_trials.unwrap_or(if named {
            EvalTrialsFilter::Include
        } else {
            EvalTrialsFilter::Exclude
        });
        pass.read_ahead(&ids).await;
        for id in ids {
            let Some(facts) = pass.run_facts(&id).await? else {
                continue;
            };
            let run = &facts.summary;
            let trial = run.eval_trial.is_some();
            self.trials.learned(&id, trial);
            if !passes_trial_filter(eval_trials, trial) {
                continue;
            }
            let hidden = match dry_runs {
                RunsListParamsDryRuns::Exclude => run.dry_run.is_some(),
                RunsListParamsDryRuns::Only => run.dry_run.is_none(),
                RunsListParamsDryRuns::Include => false,
            };
            if hidden
                || !asked(params.request_id.as_ref(), run.request_id.as_ref())
                || !asked(params.work_item_id.as_ref(), run.work_item_id.as_ref())
                || !asked(params.parent_run_id.as_ref(), run.parent_run_id.as_ref())
                || (params.roots == Some(true) && run.parent_run_id.is_some())
                || !asked(params.workflow_id.as_ref(), Some(&run.workflow_id))
                || !asked(params.workflow_version.as_ref(), Some(&run.workflow_version))
            {
                continue;
            }
            if let Some(outcomes) = params.outcome.as_ref().filter(|outcomes| !outcomes.is_empty())
                && !run.outcome.is_some_and(|outcome| outcomes.contains(&outcome))
            {
                continue;
            }
            if from.is_some() || to.is_some() {
                let created = orrery_js::date::parse(&run.created_at);
                let early = from.is_some_and(|from| !created.zip(from).is_some_and(|(created, from)| created >= from));
                let late = to.is_some_and(|to| !created.zip(to).is_some_and(|(created, to)| created < to));
                if early || late {
                    continue;
                }
            }
            let view = pass.run_view(&facts).await?;
            if still_matches(&view, params) {
                rows.push(view);
            }
        }
        // `list_runs` is oldest first and ids are time-ordered, but createdAt is what a client sorts by.
        // The id breaks ties, so a page boundary is the same on every call over the same store.
        rows.sort_by(|a, b| compare_runs_list_order(place(a), place(b)));
        let total = rows.len() as i64;
        // A cursor (2.8) is a place in that order, so the page after it is the same rows however
        // many runs were created since the cursor was handed out; `total` still counts them all.
        if let Some(cursor) = &params.cursor {
            rows.retain(|row| is_after_runs_list_cursor(place(row), cursor));
        }
        let shown = page(&rows, params.offset, params.limit);
        let mut runs = Vec::with_capacity(shown.len());
        for view in shown {
            let detailed = if params.operations == Some(true) {
                pass.operations_row(&view.id).await?
            } else {
                None
            };
            // The page was filtered on the listing pass. A run that has since moved out of the filter
            // (its status or outcome changed) keeps the plain row that matched, frozen without
            // operations, rather than a newer projection the filter would not have returned.
            runs.push(
                detailed
                    .filter(|detailed| still_matches(detailed, params))
                    .unwrap_or_else(|| view.clone()),
            );
        }
        let more = params.offset + (shown.len() as i64) < rows.len() as i64;
        Ok(RunsListResult {
            runs,
            total,
            next_cursor: shown.last().filter(|_| more).map(|last| runs_list_cursor(place(last))),
            as_of: pass.as_of,
        })
    }

    /// One run, whole: the tree of steps and attempts, its children, its artifacts.
    ///
    /// The TypeScript reads the state of a run that is driven here from the run itself, as it changes. The
    /// state here is a copy, so one that parked or ended meanwhile is read once more.
    pub async fn runs_get(&self, params: &RunsGetParams) -> Result<RunsGetResult> {
        let pass = self.pass();
        let found = self.run_as_it_is(&pass, params).await?;
        if pass.outdated() {
            return self.run_as_it_is(&self.pass(), params).await;
        }
        Ok(found)
    }

    async fn run_as_it_is(&self, pass: &Pass<'_>, params: &RunsGetParams) -> Result<RunsGetResult> {
        let state = self.orc.get_state(&params.run_id).await?;
        let agent_by_step = agent_sessions_by_step(&*self.orc, &params.run_id).await?;
        let agent_of = |step: &str| agent_by_step.get(step).map(|agent| &*agent.agent_id);
        let facts = facts_from_state(&state, agent_of);
        let mut run = pass.run_view(&facts).await?;
        if params.operations == Some(true) {
            let children: HashSet<&String> = state.steps.values().flat_map(|step| &step.child_run_ids).collect();
            run.operations = pass
                .operations_of(&params.run_id, state.last_seq, facts.progress, children.len() as i64)
                .await?;
        }
        let mut steps = Vec::with_capacity(state.step_order.len());
        for step in state.step_order.iter().filter_map(|id| state.steps.get(id)) {
            steps.push(self.step_view(pass, step, agent_by_step.get(&step.id)).await?);
        }
        let on_disk = self.version_on_disk(&state.run.workflow_id);
        // Pinned only against a version that is on disk: an unregistered workflow has nothing newer.
        run.workflow_pinned = Some(on_disk.is_some_and(|version| version != state.run.workflow_version));
        // The graph the run is walking: its pinned definition when the file has moved on (#179).
        // A dry run walked the exact simulated definition it kept (#183), never the catalog's.
        let definition = if state.run.dry_run.is_some() {
            dry_run_definition(&*self.orc, &state).await?.map(Arc::new)
        } else {
            self.definition_or_none(&state.run.workflow_id, &state.run.workflow_version)
                .await?
        };
        let traversal = traversal_view(&state, definition.as_deref());
        let mut artifacts: Vec<_> = state.artifacts.values().collect();
        artifacts
            .sort_by(|a, b| locale_compare(&a.created_at, &b.created_at).then_with(|| locale_compare(&a.id, &b.id)));
        Ok(RunsGetResult {
            admission_execution: None,
            continuation: None,
            run,
            steps,
            traversal: Some(traversal),
            artifacts: artifacts.into_iter().map(artifact_view).collect(),
            provenance: state.run.provenance,
            workspace: state.run.workspace,
            vars: state.run.vars,
            last_seq: state.last_seq,
            as_of: pass.as_of.clone(),
        })
    }

    /// `runs.dryRunReport` (#183): what a dry run did, traced from its tree's logs. Read-only.
    pub async fn runs_dry_run_report(&self, params: &RunsDryRunReportParams) -> Result<RunsDryRunReportResult> {
        Ok(RunsDryRunReportResult {
            report: dry_run_report(&*self.orc, &params.run_id).await?,
            as_of: self.clock.iso_now(),
        })
    }

    /// `runs.recovery` (#357): the same assessment `orrery recovery` prints, read from the run's
    /// log and the store. Read-only: no lease, nothing written. `principal_id` is the caller, so
    /// a run started by someone else says so rather than offering a checkpoint attempt. Without
    /// `artifacts` (a caller lacking `artifacts.read`) no artifact is read or named, and each
    /// checkpoint is unverified on that point rather than blocked.
    pub async fn runs_recovery(
        &self,
        params: &RunsRecoveryParams,
        principal_id: Option<&str>,
        artifacts: bool,
    ) -> Result<RunsRecoveryResult> {
        let as_of = self.clock.iso_now();
        let summary = self.orc.get_summary(&params.run_id).await?;
        let options = RecoveryPreviewOptions {
            checkpoint: params.checkpoint.clone().filter(|id| !id.is_empty()),
            principal_id: principal_id.filter(|id| !id.is_empty()).map(str::to_owned),
            artifacts,
            current_workflow_version: self.version_on_disk(&summary.workflow_id),
            current_config_generation: self
                .orc
                .generations()
                .map(|generations| generations.current().snapshot.id.clone()),
            ..RecoveryPreviewOptions::default()
        };
        let assessment = preview_recovery(self.orc.stores(), &params.run_id, options).await?;
        Ok(RunsRecoveryResult { assessment, as_of })
    }

    /// One page of the log. `after` walks forward from a sequence number, `before` walks back
    /// to the `limit` events immediately preceding one; either way the page reads oldest first,
    /// so the timeline renders the same code path in both directions.
    ///
    /// The page is a ranged read, not a slice of the whole log (#208): the store scans to the
    /// page and stops, so scrolling up through a run whose log is tens of thousands of
    /// `agent.update` lines costs a page rather than the log. `lastSeq` comes from the store
    /// for the same reason - it is the end of the log, which no page has to contain.
    ///
    /// `hasMore` is one event's worth of over-asking: the page is requested one longer than the
    /// client asked for, and the extra - which is the *oldest* of a backward page and the
    /// newest of a forward one - is dropped after it has answered the question.
    pub async fn runs_events(&self, params: &RunsEventsParams) -> Result<RunsEventsResult> {
        let as_of = self.clock.iso_now();
        let events = &self.orc.stores().events;
        let Some(last_seq) = events.last_seq(&params.run_id).await? else {
            return Err(
                OrreryError::new(ErrorCode::RunNotFound, format!("run {} not found", params.run_id))
                    .with_details(json!({ "runId": params.run_id })),
            );
        };
        // An unknown type matches nothing rather than failing: a newer client may ask for an
        // event type this daemon's engine does not emit. The two filters are an AND, and the
        // store applies both *before* it counts against the limit, so the cursors below are
        // cursors into the filtered sequence while staying the run's own sequence numbers.
        let range = EventRange {
            after: params.after,
            before: params.before,
            limit: Some(params.limit + 1),
            types: params.types.clone().filter(|types| !types.is_empty()),
            matches: params.step_run_id.clone().map(|id| {
                Rc::new(move |event: &orrery_model::OrreryEvent| Ok(step_run_id_of(event) == Some(&*id))) as Rc<_>
            }),
            ..EventRange::default()
        };
        let mut got = events.read_range(&params.run_id, range).await?;
        let limit = usize::try_from(params.limit).unwrap_or(0);
        let has_more = got.len() > limit;
        if has_more {
            if params.before.is_some() {
                got.drain(..got.len() - limit);
            } else {
                got.truncate(limit);
            }
        }
        Ok(RunsEventsResult {
            next_cursor: got.last().map(|event| event.seq),
            prev_cursor: got.first().map(|event| event.seq),
            // A log written before #365 still holds credential ids on disk; no reader is shown one.
            events: got.iter().map(|event| public_event(event).into_owned()).collect(),
            has_more,
            last_seq,
            as_of,
        })
    }

    /// Who owns which work item, and whether the run that took it is still alive.
    pub async fn claims_list(&self, params: &ClaimsListParams, scope: Option<&ListScope>) -> Result<ClaimsListResult> {
        let pass = self.pass();
        let mut held = Vec::new();
        for claim in self.orc.stores().claims.list().await? {
            if !asked(params.run_id.as_ref(), Some(&claim.run_id))
                || !asked(params.work_item_id.as_ref(), Some(&claim.work_item_id))
            {
                continue;
            }
            // A claim held by a hidden run is dropped before its owner's log is read for the row.
            if match scope {
                Some(scope) => scope.visible(&claim.run_id).await?,
                None => true,
            } {
                held.push(claim);
            }
        }
        if let Some(scope) = scope {
            scope.set_applied();
        }
        held.sort_by(|a, b| {
            locale_compare(&a.at, &b.at).then_with(|| locale_compare(&a.work_item_id, &b.work_item_id))
        });
        let mut claims = Vec::with_capacity(held.len());
        for claim in &held {
            claims.push(self.claim_view(&pass, claim).await?);
        }
        Ok(ClaimsListResult {
            claims,
            as_of: pass.as_of,
        })
    }

    /// The run's definition at the version it recorded, or nothing when neither the file nor the
    /// store has it. A run with no stored copy falls back to the file on disk, as a run that
    /// predates versioning does in the engine.
    async fn definition_or_none(&self, workflow_id: &str, version: &str) -> Result<Option<Arc<WorkflowDefinition>>> {
        match self.orc.definition_for(workflow_id, version, false).await {
            Ok(definition) => Ok(Some(definition)),
            Err(e) if e.is(ErrorCode::WorkflowNotFound) || e.is(ErrorCode::WorkflowVersionNotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// The version of the file on disk for this workflow (or the root of a nested id), if it is registered.
    pub(super) fn version_on_disk(&self, workflow_id: &str) -> Option<String> {
        let root_id = workflow_id
            .split(INLINE_WORKFLOW_SEPARATOR)
            .next()
            .unwrap_or(workflow_id);
        let workflows = self.orc.workflows();
        workflows.get(root_id).ok().map(|def| def.version.clone())
    }

    async fn step_view(&self, pass: &Pass<'_>, step: &StepRun, agent: Option<&AgentSessionRef>) -> Result<StepView> {
        let ended = match &step.completed_at {
            Some(completed_at) => orrery_js::date::parse(completed_at),
            None => pass.now(),
        };
        let result = step.result.as_ref();
        let skipped_branches = step
            .skipped_branches
            .iter()
            .map(|skipped| SkippedBranchView {
                branch: skipped.branch.clone(),
                reason: SkippedBranchViewReason::parse(skipped.reason.as_str())
                    .expect("the two reasons are one schema"),
                work_item_id: filled(skipped.work_item_id.as_ref()),
            })
            .collect();
        let mut view = StepView::new(
            step.id.clone(),
            step.run_id.clone(),
            step.node_id.clone(),
            step.node_type.clone(),
            step.attempt,
            display_status_for_step(step.status, step.waiting_on.as_deref()),
            step.scheduled_at.clone(),
            step.input_artifact_ids.clone(),
            result.map(|result| result.artifact_ids.clone()).unwrap_or_default(),
            self.child_views(pass, &step.children).await?,
            skipped_branches,
        );
        view.reused_from = step.reused_from.as_ref().map(|from| StepViewReusedFrom {
            run_id: from.run_id.clone(),
            step_run_id: from.step_run_id.clone(),
        });
        view.forked_from = step.forked_from.as_ref().map(|from| StepViewForkedFrom {
            step_run_id: from.step_run_id.clone(),
            point: from
                .point
                .and_then(|point| StepViewForkedFromPoint::parse(point.as_str())),
            empty: from.empty,
        });
        if let Some(reused) = step.reused_children.as_deref().filter(|reused| !reused.is_empty()) {
            view.reused_children = Some(self.child_views(pass, reused).await?);
        }
        view.effect_review = step.effect_review.as_ref().map(|review| StepViewEffectReview {
            decision: StepViewEffectReviewDecision::parse(review.decision.as_str())
                .expect("the two decisions are one schema"),
            at: review.at.clone(),
            note: filled(review.note.as_ref()),
        });
        view.iteration = step.iteration;
        view.waiting_on = filled(step.waiting_on.as_ref());
        view.started_at = step.started_at.clone();
        view.finished_at = step.completed_at.clone();
        view.duration_ms = elapsed(step.started_at.as_deref(), ended);
        view.agent_id = agent.map(|agent| agent.agent_id.clone());
        view.model = agent.and_then(|agent| agent.model.clone());
        view.agent_session_id = filled(step.agent_session_id.as_ref());
        view.choice = result.and_then(|result| filled(result.choice.as_ref()));
        view.message = result.and_then(|result| filled(result.message.as_ref()));
        view.error = step.error.as_ref().map(view_error);
        Ok(view)
    }

    async fn child_views(&self, pass: &Pass<'_>, links: &[ChildRunLink]) -> Result<Vec<ChildRunView>> {
        let mut children = Vec::with_capacity(links.len());
        for link in links {
            let (name, status, outcome) = match pass.run_facts(&link.run_id).await? {
                Some(facts) => (
                    pass.naming(&facts.summary).await?.name,
                    pass.display_status(&facts).await?,
                    facts.summary.outcome,
                ),
                // The parent's log says it spawned this run and the store has no log for it.
                None => (link.run_id.clone(), DisplayStatus::Stale, None),
            };
            children.push(ChildRunView {
                run_id: link.run_id.clone(),
                name,
                status,
                outcome,
                branch: filled(link.branch.as_ref()),
                work_item_id: filled(link.work_item_id.as_ref()),
                resumed: link.resumed.filter(|resumed| *resumed),
            });
        }
        Ok(children)
    }

    async fn claim_view(&self, pass: &Pass<'_>, claim: &WorkItemClaim) -> Result<ClaimView> {
        let facts = pass.run_facts(&claim.run_id).await?;
        let item = pass.work_item(Some(&claim.work_item_id)).await?;
        let owner = match &facts {
            Some(facts) => ClaimOwnerView {
                run_id: claim.run_id.clone(),
                name: Some(pass.naming(&facts.summary).await?.name),
                status: pass.display_status(facts).await?,
                missing: false,
                // The same rule `release_claim` enforces: an owner that cannot resume.
                releasable: matches!(
                    facts.summary.status,
                    RunStatus::Completed | RunStatus::Failed | RunStatus::Cancelled
                ),
            },
            None => ClaimOwnerView {
                run_id: claim.run_id.clone(),
                name: None,
                status: DisplayStatus::Stale,
                missing: true,
                releasable: true,
            },
        };
        Ok(ClaimView {
            work_item_id: claim.work_item_id.clone(),
            work_item: item.as_deref().map(work_item_view),
            branch: claim.branch.clone(),
            step_run_id: filled(claim.step_run_id.as_ref()),
            claimed_at: claim.at.clone(),
            owner,
        })
    }
}
