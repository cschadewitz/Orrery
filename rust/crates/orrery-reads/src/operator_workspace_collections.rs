//! The operator page collections over the workspace's agents and plans (#1882, protocol 2.84), from
//! packages/daemon/src/operator-workspace-collections.ts: `agents`, `plans`, `planItems` and
//! `schedule`, the reads a coordinator needs beside the run collections. Each is a bounded projection
//! of a read the daemon already answers (`agents.list`, `plans.list`, `items.list`, `schedule.get`,
//! `schedule.explain`), never the whole view: no agent command or error text, no plan description, no
//! rationale or prose beyond a title.
//!
//! Paging, cursors and authority stay in `OperatorReadModel`. A collection captures its rows when it
//! opens, and its revision changes whenever what a cursor's offset counts could change, so a cursor
//! never skips or repeats a row.

use std::collections::HashMap;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_auth::errors::plan_not_found;
use orrery_auth::method::PlanRunVisible;
use orrery_auth::principal::{Permission, Principal, holds, plan_allowed, plans_restricted};
use orrery_base::{Json, LocalBoxFuture, Result};
use orrery_js::json::to_value;
use orrery_js::string;
use orrery_model::DecisionStatus;
use orrery_protocol::generated::agents::AgentsListResult;
use orrery_protocol::generated::plan::{
    DecisionsListParams, DependenciesListParams, DependencyTargetView, ItemsListParams, RisksListParams,
    ScheduleExplainParams, ScheduleGetParams,
};
use orrery_protocol::operator_reads::{OperatorCollection, OperatorPageParams, OperatorRow};

use crate::agent_model::AgentModel;
use crate::operator_read_model::{
    AllowsRun, OperatorCollections, OperatorSnapshot, RevisionOf, listed_rows, open_collection, revision_digest,
};
use crate::plan_model::PlanModel;

const MAX_WORK_ITEM_IDS: usize = 100;
const MAX_REASONS: usize = 64;
/// In UTF-16 units.
const MAX_REASON_CHARS: isize = 2000;
/// The items of a plan are read this many at a time.
const ITEMS_AT_ONCE: i64 = 500;

/// A snapshot over rows read once; the revision is `revision_of` the rows, read again to compare.
async fn captured<F>(
    read: impl Fn() -> F + 'static,
    revision_of: fn(&[OperatorRow]) -> Json,
) -> Result<OperatorSnapshot>
where
    F: Future<Output = Result<Vec<OperatorRow>>> + 'static,
{
    let digest = move |rows: &[OperatorRow]| revision_digest(RevisionOf::Workspace, &revision_of(rows));
    let rows = read().await?;
    let revision = digest(&rows);
    let current = move || {
        let rows = read();
        async move { Ok(digest(&rows.await?)) }
    };
    Ok(OperatorSnapshot::new(revision, listed_rows(rows), current))
}

fn whole_rows(rows: &[OperatorRow]) -> Json {
    to_value(rows)
}

fn row_ids(rows: &[OperatorRow]) -> Json {
    rows.iter().map(|row| Json::from(row.id.as_str())).collect()
}

/// At most `MAX_WORK_ITEM_IDS` ids, and says when there were more.
fn with_work_items(mut row: OperatorRow, mut ids: Vec<String>) -> OperatorRow {
    if ids.is_empty() {
        return row;
    }
    if ids.len() > MAX_WORK_ITEM_IDS {
        ids.truncate(MAX_WORK_ITEM_IDS);
        row.omitted = Some(vec!["more-work-items".to_owned()]);
    }
    row.work_item_ids = Some(ids);
    row
}

fn reasons<'a>(lines: impl IntoIterator<Item = &'a String>) -> Option<Vec<String>> {
    let lines = lines.into_iter().take(MAX_REASONS);
    let lines: Vec<String> = lines
        .map(|line| string::slice(line, 0, Some(MAX_REASON_CHARS)))
        .collect();
    (!lines.is_empty()).then_some(lines)
}

/// `text ? text : undefined`.
fn some_text(text: Option<String>) -> Option<String> {
    text.filter(|text| !text.is_empty())
}

/// `limit ? limit : undefined`: a cap of 0 is no cap.
fn some_limit(limit: Option<i64>) -> Option<i64> {
    limit.filter(|limit| *limit != 0)
}

/// `agents.list` without its pools.
pub type ListAgents = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<AgentsListResult>>>;

/// As the model answers it.
pub fn list_agents(model: Rc<AgentModel>) -> ListAgents {
    Rc::new(move || {
        let model = model.clone();
        Box::pin(async move { model.agents_list(false).await })
    })
}

/// `agents`: each configured agent with its health and open sessions, then one `session-slots` row for
/// the daemon: sessions in use, the cap when one is set, and steps queued for a slot. Health and use
/// move all the time, so the revision covers which agents there are and in what order, which is what a
/// cursor counts; the counts are as of the page.
pub fn operator_agent_collections(agents: ListAgents) -> OperatorCollections {
    let open = open_collection(move |_, _| {
        let agents = agents.clone();
        captured(
            move || {
                let list = agents();
                async move { Ok(agent_rows(list.await?)) }
            },
            row_ids,
        )
    });
    OperatorCollections::from_iter([(OperatorCollection::Agents, open)])
}

fn agent_rows(list: AgentsListResult) -> Vec<OperatorRow> {
    let slots = list.session_slots;
    let mut rows: Vec<OperatorRow> = Vec::with_capacity(list.agents.len() + 1);
    for agent in list.agents {
        let mut row = OperatorRow::new(agent.id.clone(), "agent".to_owned());
        row.agent_id = Some(agent.id.clone());
        row.host_id = Some(agent.host_id);
        row.status = Some(agent.state.to_string());
        row.text = some_text(agent.name);
        row.at = some_text(agent.last_seen_at);
        row.error_code = agent.last_error.map(|error| error.code);
        row.model_id = some_text(agent.default_model);
        row.counts = slots.as_ref().map(|slots| {
            let open = slots.in_use.agents.get(&agent.id).copied().unwrap_or(0);
            let limit = some_limit(slots.limits.agents.get(&agent.id).copied());
            let mut counts = IndexMap::from([("sessions".to_owned(), open)]);
            counts.extend(limit.map(|limit| ("maxSessions".to_owned(), limit)));
            counts
        });
        row.omitted = Some(vec!["command".to_owned(), "error-message".to_owned()]);
        rows.push(row);
    }
    if let Some(slots) = slots {
        let mut counts = IndexMap::from([
            ("sessions".to_owned(), slots.in_use.total),
            ("queued".to_owned(), slots.queued),
        ]);
        let limit = some_limit(slots.limits.max_agent_sessions);
        counts.extend(limit.map(|limit| ("maxSessions".to_owned(), limit)));
        let mut row = OperatorRow::new("session-slots".to_owned(), "session-slots".to_owned());
        row.counts = Some(counts);
        rows.push(row);
    }
    rows
}

/// `plans`, `planItems` and `schedule`. They need `plan.read`: over every plan for an unrestricted
/// scope, or, for a scope that names its plans (#366), over those plans only. The plan methods' boundary
/// applies before anything is read: `plans` lists only plans in scope, and a plan out of scope is the
/// same not-found a plan that does not exist gets, by id or by key. A run id still travels only to a
/// caller that may read that run.
pub fn operator_plan_collections(plans: Rc<PlanModel>, allows_run: AllowsRun) -> OperatorCollections {
    let source = PlanSource { plans, allows_run };
    let collection = |read: ReadRows| {
        let source = source.clone();
        open_collection(move |params, principal| {
            let asked = Asked {
                source: source.clone(),
                params,
                principal,
            };
            captured(move || read(asked.clone()), whole_rows)
        })
    };
    OperatorCollections::from_iter([
        (OperatorCollection::Plans, collection(|asked| Box::pin(asked.plans()))),
        (
            OperatorCollection::PlanItems,
            collection(|asked| Box::pin(asked.items())),
        ),
        (
            OperatorCollection::Schedule,
            collection(|asked| Box::pin(asked.schedule())),
        ),
    ])
}

type ReadRows = fn(Asked) -> LocalBoxFuture<'static, Result<Vec<OperatorRow>>>;

#[derive(Clone)]
struct PlanSource {
    plans: Rc<PlanModel>,
    allows_run: AllowsRun,
}

/// One caller's page, opened. Its rows are read once for the page and once more to compare.
#[derive(Clone)]
struct Asked {
    source: PlanSource,
    params: OperatorPageParams,
    principal: Principal,
}

impl Asked {
    /// Whether the caller may see a run.
    fn run_visible(&self) -> PlanRunVisible {
        let (principal, allows_run) = (self.principal.clone(), self.source.allows_run.clone());
        Rc::new(move |run_id| {
            let allowed = holds(&principal, Permission::RunsRead).then(|| allows_run(&principal, run_id));
            Box::pin(async move {
                match allowed {
                    Some(allowed) => allowed.await,
                    None => Ok(false),
                }
            })
        })
    }

    /// The plan's id if the principal may see it; otherwise the not-found a missing plan gets. The read
    /// model asks for a `planId` before it opens a collection of one plan.
    async fn visible_plan(&self) -> Result<String> {
        let id_or_key = self.params.plan_id.as_deref().unwrap_or_default();
        let plan = self.source.plans.service().require_plan(id_or_key).await?;
        let scope = &self.principal.scope;
        if plans_restricted(scope) && !plan_allowed(scope, &plan.id, &plan.key) {
            return Err(plan_not_found(id_or_key));
        }
        Ok(plan.id)
    }

    async fn plans(self) -> Result<Vec<OperatorRow>> {
        let all = self.source.plans.plans_list(None).await?.plans;
        let asked = some_text(self.params.plan_id);
        let shown = all.into_iter().filter(|plan| {
            plan_allowed(&self.principal.scope, &plan.id, &plan.key)
                && asked
                    .as_ref()
                    .is_none_or(|asked| plan.id == *asked || plan.key == *asked)
        });
        let rows = shown.map(|plan| {
            let mut row = OperatorRow::new(plan.id.clone(), "plan".to_owned());
            row.plan_id = Some(plan.id);
            row.slug = Some(plan.key);
            row.text = Some(plan.title);
            row.status = Some(plan.status.to_string());
            let counts = plan.counts.into_iter();
            row.counts = Some(counts.map(|(class, count)| (class.to_string(), count)).collect());
            row.at = Some(plan.updated_at);
            row.omitted = Some(vec!["description".to_owned(), "policy".to_owned()]);
            row
        });
        Ok(rows.collect())
    }

    async fn items(self) -> Result<Vec<OperatorRow>> {
        let plan_id = self.visible_plan().await?;
        let plans = &self.source.plans;
        let visible = self.run_visible();
        let row = |id: String, kind: &str, slug: String, text: String, status: String, at: String| {
            let mut row = OperatorRow::new(id, kind.to_owned());
            row.plan_id = Some(plan_id.clone());
            row.slug = Some(slug);
            row.text = Some(text);
            row.status = Some(status);
            row.at = Some(at);
            row
        };

        let mut upstream: HashMap<String, Vec<String>> = HashMap::new();
        let edges = plans
            .dependencies_list(&DependenciesListParams::new(plan_id.clone()))
            .await?;
        for edge in edges.dependencies {
            if let DependencyTargetView::WorkItem(target) = edge.target {
                upstream.entry(edge.from).or_default().push(target.work_item_id);
            }
        }
        let mut rows = Vec::new();
        let mut offset = 0;
        loop {
            let params = ItemsListParams {
                limit: ITEMS_AT_ONCE,
                offset,
                ..ItemsListParams::new(plan_id.clone())
            };
            let page = plans.items_list(&params).await?;
            let read = page.items.len() as i64;
            for item in page.items {
                let mut of = row(
                    item.id.clone(),
                    "plan-item",
                    item.slug,
                    item.title,
                    item.status,
                    item.updated_at,
                );
                of.classification = Some(item.classification.to_string());
                of.request_id = Some(item.request_id);
                of.risk_level = Some(item.risk.level.to_string());
                if let Some(run_id) = some_text(item.run_id)
                    && visible(&run_id).await?
                {
                    of.run_id = Some(run_id);
                }
                of.work_item_id = Some(item.id.clone());
                rows.push(with_work_items(of, upstream.get(&item.id).cloned().unwrap_or_default()));
            }
            offset += read;
            if read == 0 || offset >= page.total {
                break;
            }
        }
        let open = DecisionsListParams {
            status: Some(vec![DecisionStatus::Open]),
            ..DecisionsListParams::new(plan_id.clone())
        };
        for decision in plans.decisions_list(&open).await?.decisions {
            let status = decision.status.to_string();
            let (kind, title) = ("plan-decision", decision.title);
            let of = row(decision.id, kind, decision.key, title, status, decision.updated_at);
            let blocks = decision.blocks.into_iter().map(|item| item.id).collect();
            rows.push(with_work_items(of, blocks));
        }
        for risk in plans.risks_list(&RisksListParams::new(plan_id.clone())).await?.risks {
            if !risk.open {
                continue;
            }
            let status = risk.status.to_string();
            let mut of = row(risk.id, "plan-risk", risk.key, risk.title, status, risk.updated_at);
            of.risk_level = Some(risk.level.to_string());
            rows.push(with_work_items(
                of,
                risk.affects.into_iter().map(|item| item.id).collect(),
            ));
        }
        Ok(rows)
    }

    async fn schedule(self) -> Result<Vec<OperatorRow>> {
        let plan_id = self.visible_plan().await?;
        let plans = &self.source.plans;
        let schedule = plans.schedule_get(&ScheduleGetParams { plan_id }).await?.schedule;
        let entry = |work_item_id: &str, slug: &str, class: &str, reasons: Option<Vec<String>>| {
            let mut row = OperatorRow::new(work_item_id.to_owned(), "scheduled-item".to_owned());
            row.plan_id = Some(schedule.plan_id.clone());
            row.work_item_id = Some(work_item_id.to_owned());
            row.slug = Some(slug.to_owned());
            row.classification = Some(class.to_owned());
            row.reasons = reasons;
            row
        };
        let mut entries = Vec::new();
        for item in &schedule.ready {
            entries.push(entry(&item.work_item_id, &item.slug, "ready", reasons(&item.reasons)));
        }
        for item in &schedule.waiting {
            entries.push(entry(&item.work_item_id, &item.slug, "waiting", reasons(&item.on)));
        }
        for item in &schedule.held {
            let mut row = entry(&item.work_item_id, &item.slug, "held", reasons([&item.reason]));
            row.risk_level = Some(item.level.to_string());
            entries.push(row);
        }
        for item in &schedule.unschedulable {
            let why = reasons([&item.reason]);
            entries.push(entry(&item.work_item_id, &item.slug, "unschedulable", why));
        }
        let Some(asked) = some_text(self.params.item_id.clone()) else {
            return Ok(entries);
        };
        // One item, with the scheduler's whole account of it, wherever it sits.
        let item = plans.service().require_item(&schedule.plan_id, &asked).await?;
        let explain = ScheduleExplainParams {
            plan_id: schedule.plan_id.clone(),
            work_item_id: item.id.clone(),
        };
        let explained = plans.schedule_explain(&explain, Some(&self.run_visible())).await?;
        let listed = entries
            .into_iter()
            .find(|entry| entry.work_item_id.as_ref() == Some(&item.id));
        let (listed_class, risk_level) = match listed {
            Some(listed) => (listed.classification, listed.risk_level),
            None => (None, None),
        };
        let settled = [
            ("running", &schedule.running),
            ("done", &schedule.done),
            ("failed", &schedule.failed),
        ];
        let settled = settled.into_iter().find(|(_, slugs)| slugs.contains(&item.slug));
        let class = listed_class.unwrap_or_else(|| settled.map_or("unknown", |(class, _)| class).to_owned());
        let mut row = entry(&item.id, &item.slug, &class, reasons(&explained.lines));
        row.risk_level = risk_level;
        Ok(vec![row])
    }
}
