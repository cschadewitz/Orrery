//! The usage ledger in the daemon (#345, incubating flag `usage-ledger`): a run is recorded when it
//! ends, and `usage.summary` first records what is missing. That covers runs still going, runs that
//! ended while no daemon was up, and those from before the flag was turned on.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

use futures_util::future::join_all;
use orrery_auth::method::PlanRunVisible;
use orrery_base::{Logger, OrreryError, Promise, Result, Subscription, describe_error, json};
use orrery_core::usage::{
    UsageAmounts, UsageGroup, UsageGroupTotals, UsageTotals, UsageWindow, summarize_usage, usage_source_of,
};
use orrery_js::date;
use orrery_model::{OrreryEventType, UsageEntry};
use orrery_protocol::generated::usage::{
    CostsItem, UsageSummaryParams, UsageSummaryParamsBy, UsageSummaryResult, UsageSummaryResultGroups,
    UsageSummaryResultSources, UsageTotalsView, UsageTotalsViewCost, UsageTotalsViewTokens,
};
use orrery_run::orchestrator::OrchestratorControl;
use orrery_store::{EventFilter, UsageLedger};

#[derive(Clone)]
pub struct UsageModelOptions {
    pub orchestrator: Rc<dyn OrchestratorControl>,
    pub ledger: UsageLedger,
    pub logger: Rc<dyn Logger>,
    /// A `--read-only` daemon records nothing.
    pub read_only: bool,
}

const ENDED: [OrreryEventType; 3] = [
    OrreryEventType::RunCompleted,
    OrreryEventType::RunFailed,
    OrreryEventType::RunCancelled,
];

pub struct UsageModel {
    options: UsageModelOptions,
    /// When each run this process has recorded had ended, by its log.
    settled: RefCell<HashMap<String, String>>,
    pending: RefCell<Vec<Promise<()>>>,
    listening: RefCell<Option<Subscription>>,
}

impl UsageModel {
    pub fn new(options: UsageModelOptions) -> Rc<Self> {
        let model = Rc::new(UsageModel {
            options,
            settled: RefCell::default(),
            pending: RefCell::default(),
            listening: RefCell::default(),
        });
        if !model.options.read_only {
            let filter = EventFilter {
                types: Some(ENDED.to_vec()),
                ..EventFilter::default()
            };
            let listener = Rc::downgrade(&model);
            let listener = Rc::new(move |event: &orrery_model::OrreryEvent| {
                if let Some(model) = Weak::upgrade(&listener) {
                    model.ended(event.run_id.clone(), event.at.clone());
                }
            });
            let events = &model.options.orchestrator.stores().events;
            let listening = events.subscribe(listener, filter);
            model.listening.replace(Some(listening));
        }
        model
    }

    fn ended(self: Rc<Self>, run_id: String, at: String) {
        let model = self.clone();
        let work = Promise::spawn(async move {
            model.record(&run_id, Some(&at)).await;
        });
        let mut pending = self.pending.borrow_mut();
        pending.retain(|work| !work.is_settled());
        pending.push(work);
    }

    /// `visible` is given for a caller limited to some runs.
    pub async fn summary(
        &self,
        params: UsageSummaryParams,
        visible: Option<&PlanRunVisible>,
    ) -> Result<UsageSummaryResult> {
        let UsageModelOptions {
            orchestrator, ledger, ..
        } = &self.options;
        let as_of = orchestrator.clock().iso_now();
        let recorded_at = ledger.recorded_at().await?;
        let mut runs = HashSet::new();
        let mut missing_runs = 0;
        for run_id in orchestrator.list_runs().await? {
            if let Some(visible) = visible
                && !visible(&run_id).await?
            {
                continue;
            }
            if !self.up_to_date(&run_id, recorded_at.get(&run_id)).await {
                missing_runs += 1;
            }
            runs.insert(run_id);
        }
        let window = UsageWindow {
            from: params.from,
            to: params.to,
        };
        // A run whose log is gone still used what it used, but nobody can say who may see it.
        let mut entries = ledger.entries(&window).await?;
        entries.retain(|entry| visible.is_none() || runs.contains(&entry.run_id));
        let summary = summarize_usage(&entries, &window, params.by.map(group_of));
        Ok(UsageSummaryResult {
            as_of,
            total: totals_view(summary.total),
            groups: summary.groups.into_iter().map(group_view).collect(),
            sources: self.sources(&entries),
            missing_runs,
        })
    }

    /// Stops listening, and waits for what is being recorded.
    pub async fn close(&self) {
        drop(self.listening.take());
        join_all(self.pending.take()).await;
    }

    /// Whether the ledger has all the run used so far, recording it first where this daemon may.
    async fn up_to_date(&self, run_id: &str, recorded_at: Option<&String>) -> bool {
        let ended = match self.options.orchestrator.get_summary(run_id).await {
            Ok(summary) => summary.completed_at,
            Err(error) => {
                self.warn(run_id, &error);
                return false;
            }
        };
        if let Some(ended) = &ended {
            if self.settled.borrow().get(run_id) == Some(ended) {
                return true;
            }
            let recorded = recorded_at.and_then(|at| date::parse(at)).zip(date::parse(ended));
            if recorded.is_some_and(|(recorded, ended)| recorded > ended) {
                return true;
            }
        }
        !self.options.read_only && self.record(run_id, ended.as_deref()).await
    }

    async fn record(&self, run_id: &str, ended: Option<&str>) -> bool {
        let UsageModelOptions {
            orchestrator, ledger, ..
        } = &self.options;
        let events = orchestrator.stores().events.clone();
        if let Err(error) = ledger.record_run(&*events, run_id).await {
            self.warn(run_id, &error);
            return false;
        }
        let mut settled = self.settled.borrow_mut();
        match ended {
            Some(ended) => settled.insert(run_id.to_owned(), ended.to_owned()),
            None => settled.remove(run_id),
        };
        true
    }

    fn sources(&self, entries: &[UsageEntry]) -> Vec<UsageSummaryResultSources> {
        let used: HashSet<&str> = entries.iter().map(|entry| entry.agent_id.as_str()).collect();
        let agents = self.options.orchestrator.agents().list_agents();
        let agents = agents.iter().filter(|agent| used.contains(agent.id.as_str()));
        agents
            .map(|agent| {
                let source = usage_source_of(agent);
                UsageSummaryResultSources {
                    tokens: source.tokens,
                    cost: source.cost,
                    balance: source.balance,
                    quota: source.quota,
                    reset_time: source.reset_time,
                    agent_id: agent.id.clone(),
                }
            })
            .collect()
    }

    fn warn(&self, run_id: &str, error: &OrreryError) {
        let fields = json!({ "runId": run_id, "error": describe_error(error) });
        self.options.logger.warn("a run's usage was not recorded", fields);
    }
}

fn group_of(by: UsageSummaryParamsBy) -> UsageGroup {
    match by {
        UsageSummaryParamsBy::Agent => UsageGroup::Agent,
        UsageSummaryParamsBy::Model => UsageGroup::Model,
        UsageSummaryParamsBy::Project => UsageGroup::Project,
        UsageSummaryParamsBy::Account => UsageGroup::Account,
        UsageSummaryParamsBy::Workflow => UsageGroup::Workflow,
        UsageSummaryParamsBy::Step => UsageGroup::Step,
    }
}

fn costs_view(costs: UsageAmounts) -> Vec<CostsItem> {
    let costs = costs.into_iter();
    costs.map(|(currency, amount)| CostsItem { currency, amount }).collect()
}

fn totals_view(totals: UsageTotals) -> UsageTotalsView {
    let UsageTotals { turns, tokens, cost } = totals;
    UsageTotalsView {
        turns,
        tokens: UsageTotalsViewTokens {
            input: tokens.input,
            cached_input: tokens.cached_input,
            cache_write: tokens.cache_write,
            output: tokens.output,
            reported: tokens.reported,
            partial: tokens.partial,
            carried: tokens.carried,
            unknown: tokens.unknown,
        },
        cost: UsageTotalsViewCost {
            actual: costs_view(cost.actual),
            estimated: costs_view(cost.estimated),
            actual_turns: cost.actual_turns,
            estimated_turns: cost.estimated_turns,
            carried: cost.carried,
            unknown: cost.unknown,
        },
    }
}

fn group_view(group: UsageGroupTotals) -> UsageSummaryResultGroups {
    let UsageTotalsView { turns, tokens, cost } = totals_view(group.totals);
    UsageSummaryResultGroups {
        turns,
        tokens,
        cost,
        key: group.key,
    }
}
