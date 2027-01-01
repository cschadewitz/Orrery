//! A run's log as usage ledger entries (#345): one for each agent turn, by the same rule as the run
//! board's figure ([`RunUsageFold`]), so a run's entries add up to what its card says. Pure: the same
//! events always give the same entries.
//!
//! An agent reports running totals, so a turn's figure is how far they rose while it was the
//! session's turn. A turn that ended without a report may be in the next one's: once a later turn of
//! the session reports, it reads `carried`, and until then `unknown`.

use std::collections::HashMap;

use orrery_model::model_usage_ledger::{Carried, CostsItem, Unknown};
use orrery_model::{
    AgentSessionControlledControl, OrreryEvent, OrreryEventPayload as Payload, UsageCost, UsageCostEstimated,
    UsageCostEstimatedMethod, UsageEntry, UsageTokens, UsageTokensReported, UsageUnknownReason,
};

use crate::events::{RunUsageFold, SessionSpend};

struct Turn {
    /// The entry without its figures.
    base: UsageEntry,
    before: SessionSpend,
    after: SessionSpend,
    /// Which figures were reported while it was the session's turn.
    said_cost: bool,
    said_tokens: bool,
    partial: bool,
}

#[derive(Default)]
struct Session {
    agent_id: String,
    host_id: String,
    model: Option<String>,
    /// The last event that the figures of its turns rest on.
    through_seq: i64,
    /// Its turns, as places in the list of all of them.
    turns: Vec<usize>,
}

fn unknown(reason: UsageUnknownReason) -> Unknown {
    Unknown { reason }
}

/// The entries of `events`, a prefix of one run's log. An entry's `through_seq` is the last of them that
/// its figures could rest on: its session's last, because another session changes none of them.
pub fn run_usage_entries(events: &[OrreryEvent]) -> Vec<UsageEntry> {
    let mut fold = RunUsageFold::default();
    let mut sessions: HashMap<&str, Session> = HashMap::new();
    let mut nodes: HashMap<&str, &str> = HashMap::new();
    let mut turns: Vec<Turn> = Vec::new();
    let mut run: Option<(&str, &str)> = None;
    for event in events {
        fold.add(event);
        match &event.payload {
            Payload::RunCreated(created) => {
                let workspace = &created.workspace;
                let project = workspace.repo.as_ref().unwrap_or(&workspace.cwd);
                run = Some((&created.workflow_id, project));
            }
            Payload::StepScheduled(step) => {
                nodes.insert(&step.step_run_id, &step.node_id);
            }
            Payload::AgentSessionOpened(opened) => {
                let session = sessions.entry(&opened.session_id).or_default();
                session.agent_id.clone_from(&opened.agent_id);
                session.host_id.clone_from(&opened.host_id);
                session.model.clone_from(&opened.model);
                session.through_seq = event.seq;
            }
            // The log says it was switched in words only, so no turn after it is put down to a model.
            Payload::AgentSessionControlled(controlled)
                if controlled.control == AgentSessionControlledControl::Model =>
            {
                if let Some(session) = sessions.get_mut(controlled.session_id.as_str()) {
                    session.model = None;
                }
            }
            Payload::AgentTurnStarted(started) => {
                // A log always opens a session before its first turn; one that does not has nobody to name.
                let Some((workflow_id, project)) = run else { continue };
                let Some(session) = sessions.get_mut(started.session_id.as_str()) else {
                    continue;
                };
                let now = fold.session(&started.session_id);
                let nothing = unknown(UsageUnknownReason::NotReported);
                session.turns.push(turns.len());
                session.through_seq = event.seq;
                turns.push(Turn {
                    base: UsageEntry {
                        id: format!("{}#{}", event.run_id, event.seq),
                        at: event.at.clone(),
                        observed_at: event.at.clone(),
                        through_seq: event.seq,
                        run_id: event.run_id.clone(),
                        workflow_id: workflow_id.to_owned(),
                        step_run_id: started.step_run_id.clone(),
                        node_id: nodes.get(started.step_run_id.as_str()).map(|node| (*node).to_owned()),
                        session_id: started.session_id.clone(),
                        agent_id: session.agent_id.clone(),
                        host_id: session.host_id.clone(),
                        model: session.model.clone(),
                        project: project.to_owned(),
                        account: None,
                        tokens: nothing.clone().into(),
                        cost: nothing.into(),
                    },
                    before: now.clone(),
                    after: now,
                    said_cost: false,
                    said_tokens: false,
                    partial: false,
                });
            }
            Payload::AgentUpdate(update) => {
                let (cost, tokens) = (&update.update.cost, &update.update.tokens);
                let Some(session) = sessions.get_mut(update.session_id.as_str()) else {
                    continue;
                };
                let last = session.turns.last().copied();
                let Some(turn) = last.and_then(|last| turns.get_mut(last)) else {
                    continue;
                };
                if cost.is_none() && tokens.is_none() {
                    continue;
                }
                session.through_seq = event.seq;
                turn.after = fold.session(&update.session_id);
                turn.base.observed_at.clone_from(&event.at);
                // Claude Code can end a crashed turn with zeroed totals: below what the session had already
                // used, that says nothing about the turn.
                if let Some(cost) = cost {
                    let used = turn.after.cost.iter().flatten().any(|(_, amount)| *amount > 0.0);
                    turn.said_cost |= !(cost.amount == 0.0 && used);
                }
                if let Some(tokens) = tokens {
                    let used = turn.after.tokens.is_some_and(|tokens| tokens.input > 0);
                    turn.said_tokens |= !(tokens.input == 0 && tokens.output == 0 && used);
                    turn.partial |= tokens.partial;
                }
            }
            _ => {}
        }
    }
    let entries = turns.iter().enumerate().map(|(place, turn)| {
        let session = sessions.get(turn.base.session_id.as_str());
        let of_session = session.map_or(&[][..], |session| &session.turns);
        let later: Vec<&Turn> = of_session
            .iter()
            .filter(|other| **other > place)
            .filter_map(|other| turns.get(*other))
            .collect();
        UsageEntry {
            through_seq: session.map_or(0, |session| session.through_seq),
            tokens: tokens_of(turn, &later),
            cost: cost_of(turn, &later),
            ..turn.base.clone()
        }
    });
    entries.collect()
}

/// What stands in for a figure a turn does not have.
enum Without {
    Unknown(Unknown),
    Carried(Carried),
}

/// `said`: whether the turn reported the figure. `later`: the first later turn of the session that did, and
/// whether its figure is known.
fn without(said: bool, later: Option<(&Turn, bool)>) -> Without {
    match later {
        _ if said => Without::Unknown(unknown(UsageUnknownReason::ForkUnsettled)),
        Some((later, true)) => Without::Carried(Carried {
            to: later.base.id.clone(),
        }),
        Some((_, false)) => Without::Unknown(unknown(UsageUnknownReason::ForkUnsettled)),
        None => Without::Unknown(unknown(UsageUnknownReason::NotReported)),
    }
}

fn tokens_of(turn: &Turn, later: &[&Turn]) -> UsageTokens {
    let Some(after) = turn.after.tokens.filter(|_| turn.said_tokens) else {
        let next = later.iter().find(|turn| turn.said_tokens);
        return match without(turn.said_tokens, next.map(|turn| (*turn, turn.after.tokens.is_some()))) {
            Without::Unknown(unknown) => unknown.into(),
            Without::Carried(carried) => carried.into(),
        };
    };
    let before = turn.before.tokens;
    let rose = |now: i64, then: Option<i64>| now - then.unwrap_or(0);
    UsageTokens::Reported(UsageTokensReported {
        input: rose(after.input, before.map(|before| before.input)),
        cached_input: rose(after.cached_input, before.map(|before| before.cached_input)),
        cache_write: after
            .cache_write
            .map(|written| rose(written, before.and_then(|before| before.cache_write))),
        output: rose(after.output, before.map(|before| before.output)),
        partial: turn.partial,
    })
}

fn cost_of(turn: &Turn, later: &[&Turn]) -> UsageCost {
    let Some(after) = turn.after.cost.as_ref().filter(|_| turn.said_cost) else {
        let next = later.iter().find(|turn| turn.said_cost);
        return match without(turn.said_cost, next.map(|turn| (*turn, turn.after.cost.is_some()))) {
            Without::Unknown(unknown) => unknown.into(),
            Without::Carried(carried) => carried.into(),
        };
    };
    let before = |currency: &str| {
        let before = turn.before.cost.as_ref();
        before.and_then(|before| before.get(currency)).copied().unwrap_or(0.0)
    };
    let costs = after.iter().map(|(currency, amount)| CostsItem {
        currency: currency.clone(),
        amount: (amount - before(currency)).max(0.0),
    });
    UsageCostEstimated::new(costs.collect(), UsageCostEstimatedMethod::Agent).into()
}
