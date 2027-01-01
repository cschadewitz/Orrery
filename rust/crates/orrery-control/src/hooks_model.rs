//! Hooks over the daemon (#1938, protocol 2.130; experimental flag `hooks`, docs/hooks.md): the reads
//! `hooks.list` and `hooks.get`, and the change seam behind `hooks.changed`.
//!
//! A view is built afresh on each read from three things the daemon already holds: the active
//! configuration generation (which hooks are declared, and where), the trust store (`check`, which
//! re-reads and re-digests each original program and never writes), and the hook journal (each
//! hook's most recent delivery). It carries the handler's kind, never a command's program,
//! arguments or environment or an `http` handler's address, headers or key, and from the journal
//! only ids, states, attempt numbers and fixed reason codes, which is all the journal holds.
//!
//! The reads write nothing and can make no hook run. Made only with the flag on, so with it
//! off the methods are not in the table and answer as unknown methods do.
//!
//! The owner's acts (#1944, protocol 2.132-2.134) are here too, present only when the daemon gives
//! `acts` (never on `--read-only`): `trust` and `revoke` through `trust_hook_as` and `revoke_hook_as`
//! (owner-only `hooks.trust`, audited by reference and digests, never trusting more than was
//! reviewed), `test` through `test_hook` (orrery-hooks: the delivery's own launch checks, runner
//! and containment, nothing recorded or applied; only with an authoritative writable-roots resolver,
//! `HooksTestSource::roots`, and without one `hooks.test` is not in the method table), and `retry`,
//! which reopens a `failed` delivery in the journal under its own id. `deliveries` is a read, filtered
//! by the caller's run visibility exactly as a last outcome is. Each act that changes something says
//! `changed`.

use std::collections::HashMap;
use std::rc::Rc;
use std::str::FromStr;

use orrery_auth::Principal;
use orrery_auth::audit::{AuditSink, AuditTransport};
use orrery_auth::method::PlanRunVisible;
use orrery_base::{
    AbortSignal, Clock, ErrorCode, Json, Listeners, LocalBoxFuture, OrreryError, Result, Subscription, json,
    system_clock,
};
use orrery_core::hooks::{DeclaredHook, HookCommandVariables, hook_events, hook_handler_kind, hook_sources};
use orrery_hooks::hooks::{
    HookEnvelopeRedaction, HookEnvelopeScope, HookSetup, HookTestContainment, HookTestEvent, HookTestOptions,
    HookTestOutcome, HookTestRefusal, HookTestRoots, HookTrustReader, test_hook,
};
use orrery_hooks::lifecycle::LifecycleEvent;
use orrery_js::json as js;
use orrery_js::string::{compare, locale_compare};
use orrery_model::WorkspaceProviderConfig;
use orrery_protocol::generated::hooks::{
    HookMatchView, HookTrustViewTrusted, HookTrustViewUnknown, HookTrustViewUntrusted, HooksTestResultOutcome,
    HooksTrustResultNotTrusted, HooksTrustResultTrusted,
};
use orrery_protocol::{
    HookDeliveryView, HookLastOutcome, HookTestFixture, HookTestRecorded, HookTrustReviewView, HookTrustView, HookView,
    HooksDeliveriesListParams, HooksDeliveriesListResult, HooksDeliveriesRetryParams, HooksDeliveriesRetryResult,
    HooksGetParams, HooksGetResult, HooksListParams, HooksListResult, HooksRevokeParams, HooksRevokeResult,
    HooksTestParams, HooksTestResult, HooksTrustParams, HooksTrustResult,
};
use orrery_reads::hook_trust::{HookTrustActs, HookTrustRequest, hook_trust_context, revoke_hook_as, trust_hook_as};
use orrery_reads::hook_trust_attention::{declared_hooks, hook_source_of};
use orrery_run::generation::GenerationMaterial;
use orrery_schema::types::UnknownValue;
use orrery_store::{
    HOOK_DELIVERY_ATTEMPTS, HookDelivery, HookDeliveryReopen, HookDeliveryState, HookJournal, HookJournalCursorSource,
    HookJournalWriteOptions, HookTrustCheck, HookTrustReview, HookTrustStore,
};
use serde::Serialize;

/// How many deliveries `hooks.deliveries.list` gives when the call names no `limit`.
const DELIVERIES_LISTED: i64 = 100;

/// Tells a subscriber the hooks a client would read may have changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HooksChange {
    /// When the change was seen, by the daemon's clock.
    pub at: String,
}

#[derive(Clone)]
pub struct HooksModelOptions {
    /// The active configuration generation: its configuration and workflows are all that is read.
    pub generation: Rc<dyn Fn() -> Rc<GenerationMaterial>>,
    /// The configuration file's directory, for `${ORRERY_CONFIG_DIR}` and `${ORRERY_HOOKS_DIR}`.
    pub config_dir: String,
    pub trust: Rc<dyn HookTrustReader>,
    /// The hook journal; absent, no view has a last outcome.
    pub journal: Option<Rc<dyn HookJournal>>,
    /// The owner's acts (#1944): absent, `trust`, `revoke`, `test` and `retry` refuse and the daemon
    /// does not list them. Never given to a `--read-only` daemon.
    pub acts: Option<HooksActsSource>,
    pub clock: Option<Rc<dyn Clock>>,
}

/// What the owner's acts need beyond the reads.
#[derive(Clone)]
pub struct HooksActsSource {
    /// The trust store itself: `inspect` for the review, `trust` and `revoke` for the acts.
    pub store: Rc<HookTrustStore>,
    /// The journal `retry` reopens a delivery in; absent, `retry` refuses.
    pub journal: Option<Rc<dyn HookJournal>>,
    /// What `hooks.test` runs with; absent, `test` refuses.
    pub test: Option<HooksTestSource>,
}

/// The lifecycle event at a place (`seq`, `index`) of a run's log and its run context, or `None`.
pub type HookTestRecordedEvents =
    Rc<dyn Fn(String, i64, i64) -> LocalBoxFuture<'static, Result<Option<HookTestRecordedEvent>>>>;

/// What `hooks.test` runs with: the daemon's own slots, identity and recorded events.
#[derive(Clone)]
pub struct HooksTestSource {
    /// The daemon's own. A test reads trust from the acts' store, whatever `trust` is here, and its
    /// workspace root is the one below, whatever `workspace_root` is here.
    pub setup: HookSetup,
    /// Every directory agents can write now: the daemon's authoritative answer, the configuration's
    /// roots and every live session's. There is no fallback to the configuration's roots: absent, the
    /// daemon does not offer `hooks.test` (`HooksModel::testing` is false) and a call to `test` is
    /// refused `HOOK_REFUSED` (`writable-roots-unavailable`) before anything starts, as is one whose
    /// resolver fails.
    pub roots: Option<HookTestRoots>,
    /// Absent: a recorded event is refused `event-unavailable`. With `roots`, that test's launch check
    /// uses them instead of `roots` above: a recorded run's own refusal roots (its admitted
    /// generation's with the daemon's), as its delivery would check.
    pub recorded: Option<HookTestRecordedEvents>,
    pub containment: Option<HookTestContainment>,
    /// Stops a test run (the daemon stopping).
    pub signal: Option<AbortSignal>,
    /// The workspace root for the envelope; the configuration's, else its directory.
    pub workspace_root: Option<String>,
}

/// A recorded event to test against, and the writable roots its own delivery would check.
#[derive(Clone)]
pub struct HookTestRecordedEvent {
    pub event: HookTestEvent,
    pub roots: Option<HookTestRoots>,
}

/// Who acts, and where the audit line goes.
#[derive(Clone)]
pub struct HookActor {
    pub principal: Principal,
    pub audit: Rc<dyn AuditSink>,
    pub transport: AuditTransport,
}

/// Whether the caller may see a run, as the guard answers it (`MethodContext::plan_run_visible`): absent
/// for a caller that sees every run. Hook definitions are configuration (`config.read`); a last outcome
/// is run activity, so a restricted caller sees one only from a run it may read, or from the
/// daemon's own journal, never from a plan or memory journal.
pub type HookRunVisibility = PlanRunVisible;

pub struct HooksModel {
    options: HooksModelOptions,
    clock: Rc<dyn Clock>,
    changes: Listeners<HooksChange>,
}

impl HooksModel {
    pub fn new(options: HooksModelOptions) -> Self {
        HooksModel {
            clock: options.clock.clone().unwrap_or_else(system_clock),
            changes: Listeners::new(),
            options,
        }
    }

    /// `hooks.list` (2.130).
    pub async fn list(
        &self,
        params: HooksListParams,
        run_visible: Option<&HookRunVisibility>,
    ) -> Result<HooksListResult> {
        let as_of = self.clock.iso_now();
        let wanted = |hook: &DeclaredHook| {
            params.scope.is_none_or(|scope| hook_source_of(&hook.origin) == scope)
                && params
                    .event
                    .is_none_or(|event| hook_events(&hook.definition).contains(&event))
                && (params.workflow_id.is_none() || hook.origin.workflow_id() == params.workflow_id.as_deref())
        };
        let hooks = self.views(wanted, run_visible).await?;
        Ok(HooksListResult { hooks, as_of })
    }

    /// `hooks.get` (2.130).
    pub async fn get(&self, params: HooksGetParams, run_visible: Option<&HookRunVisibility>) -> Result<HooksGetResult> {
        let as_of = self.clock.iso_now();
        let hooks = self.views(|hook| hook.r#ref == params.hook_ref, run_visible).await?;
        Ok(HooksGetResult {
            hook: hooks.into_iter().next(),
            as_of,
        })
    }

    /// `hooks.deliveries.list` (2.134): a read, filtered by run visibility as a last outcome is.
    pub async fn deliveries(
        &self,
        params: HooksDeliveriesListParams,
        run_visible: Option<&HookRunVisibility>,
    ) -> Result<HooksDeliveriesListResult> {
        let as_of = self.clock.iso_now();
        let nothing = |as_of| HooksDeliveriesListResult {
            deliveries: Vec::new(),
            truncated: false,
            as_of,
        };
        let Some(journal) = &self.options.journal else {
            return Ok(nothing(as_of));
        };
        // A run the caller cannot read lists nothing, as if it had no deliveries.
        if let (Some(run_id), Some(run_visible)) = (&params.run_id, run_visible)
            && !sees_run(run_visible, run_id).await
        {
            return Ok(nothing(as_of));
        }
        let state = params.state.map(|state| state.as_str());
        let mut found = visible_deliveries(&**journal, run_visible).await?;
        found.retain(|delivery| {
            params
                .hook_ref
                .as_ref()
                .is_none_or(|wanted| delivery.hook.r#ref == *wanted)
                && (params.run_id.is_none() || delivery.run_id == params.run_id)
                && state.is_none_or(|state| delivery.state == state)
        });
        found.sort_by(|a, b| {
            compare(&b.updated_at, &a.updated_at).then_with(|| locale_compare(&a.delivery_id, &b.delivery_id))
        });
        let limit = usize::try_from(params.limit.unwrap_or(DELIVERIES_LISTED)).unwrap_or(0);
        let truncated = found.len() > limit;
        let deliveries: Result<_> = found.into_iter().take(limit).map(view_of).collect();
        Ok(HooksDeliveriesListResult {
            deliveries: deliveries?,
            truncated,
            as_of,
        })
    }

    /// Whether the owner's acts are here (`HooksModelOptions::acts`).
    pub fn acting(&self) -> bool {
        self.options.acts.is_some()
    }

    /// Whether `hooks.test` can run here: the acts, a test source and its authoritative writable-roots
    /// resolver. False, the daemon leaves `hooks.test` out of its method table.
    pub fn testing(&self) -> bool {
        let test = self.options.acts.as_ref().and_then(|acts| acts.test.as_ref());
        test.is_some_and(|test| test.roots.is_some())
    }

    /// `hooks.trust` (2.132): the review without `reviewed`; exactly that trust with it.
    pub async fn trust(&self, params: HooksTrustParams, actor: HookActor) -> Result<HooksTrustResult> {
        let store = &self.acts()?.store;
        let generation = (self.options.generation)();
        let hook = declared(&generation, &params.hook_ref)?;
        let context = hook_trust_context(&generation.snapshot.config, &self.options.config_dir);
        let Some(reviewed) = params.reviewed else {
            // Step one: what trusting it would record. Trusts nothing, writes nothing.
            let review = store.inspect(context.subject(&hook)).await?;
            let shown = HookTrustReviewView {
                hook_ref: review.r#ref,
                definition_digest: review.definition_digest,
                program_path: review.program_path,
                program_digest: review.program_digest,
                interpreter_path: review.interpreter_path,
            };
            let as_of = self.clock.iso_now();
            return Ok(HooksTrustResultNotTrusted { review: shown, as_of }.into());
        };
        let reviewed = HookTrustReview {
            r#ref: hook.r#ref.clone(),
            definition_digest: reviewed.definition_digest,
            program_path: None,
            program_digest: reviewed.program_digest,
            interpreter_path: reviewed.interpreter_path,
        };
        let request = HookTrustRequest {
            hook: &hook,
            context: &context,
            reviewed: &reviewed,
        };
        let record = trust_hook_as(&actor.principal, request, &acts_of(store, &actor)).await?;
        let as_of = self.clock.iso_now();
        self.changed_at(as_of.clone());
        let trusted = HooksTrustResultTrusted {
            program_digest: record.program_digest,
            ..HooksTrustResultTrusted::new(record.r#ref, record.trust_hash, record.trusted_at, as_of)
        };
        Ok(trusted.into())
    }

    /// `hooks.revoke` (2.132).
    pub async fn revoke(&self, params: HooksRevokeParams, actor: HookActor) -> Result<HooksRevokeResult> {
        let store = &self.acts()?.store;
        // A hook no longer declared may still be revoked: its record is what ends.
        let revoked = revoke_hook_as(&actor.principal, &params.hook_ref, &acts_of(store, &actor)).await?;
        let as_of = self.clock.iso_now();
        if revoked {
            self.changed_at(as_of.clone());
        }
        Ok(HooksRevokeResult {
            hook_ref: params.hook_ref,
            revoked,
            as_of,
        })
    }

    /// `hooks.test` (2.133): run once, report, apply nothing.
    pub async fn test(
        &self,
        params: HooksTestParams,
        run_visible: Option<&HookRunVisibility>,
    ) -> Result<HooksTestResult> {
        let acts = self.acts()?;
        let Some(test) = &acts.test else {
            return Err(unsupported("this daemon cannot run hook tests"));
        };
        let generation = (self.options.generation)();
        let hook = declared(&generation, &params.hook_ref)?;
        let refuse = |reason: HookTestRefusal| refused(reason.as_str(), "hookRef", &hook.r#ref);
        let input = match (params.fixture, params.recorded) {
            (Some(fixture), _) => fixture_event(fixture).map(|event| HookTestRecordedEvent { event, roots: None }),
            (None, Some(recorded)) => {
                let recorded = recorded_event(test, recorded, run_visible).await?;
                Some(recorded.ok_or_else(|| refuse(HookTestRefusal::EventUnavailable))?)
            }
            (None, None) => None,
        };
        let input = input.ok_or_else(|| refuse(HookTestRefusal::EventInvalid))?;
        let config = &generation.snapshot.config;
        let configured = match &config.workspace {
            WorkspaceProviderConfig::Local(workspace) => workspace.root.as_ref(),
            WorkspaceProviderConfig::GitWorktree(_) | WorkspaceProviderConfig::Kepler(_) => None,
        };
        let workspace_root = test.workspace_root.as_ref().or(configured);
        let options = HookTestOptions {
            setup: HookSetup {
                trust: acts.store.clone(),
                workspace_root: workspace_root.unwrap_or(&self.options.config_dir).clone(),
                remote_paths: false,
                ..test.setup.clone()
            },
            variables: self.variables(&generation),
            // Only the authoritative resolver: absent or failing, `test_hook` refuses
            // `writable-roots-unavailable` before anything starts. Never the configuration's roots
            // alone. A recorded event's own roots when it has them; a fixture's are the daemon's.
            roots: input.roots.or_else(|| test.roots.clone()),
            signal: test.signal.clone(),
            containment: test.containment.clone(),
        };
        let result = test_hook(&hook, input.event, &options).await?;
        let outcome = match result.outcome {
            HookTestOutcome::Ok => HooksTestResultOutcome::Ok,
            HookTestOutcome::Failed => HooksTestResultOutcome::Failed,
        };
        let containment = result.containment.map(|kind| word(kind.as_str()));
        Ok(HooksTestResult {
            decision: result.decision.as_deref().map(word).transpose()?,
            reason_code: result.reason_code.map(|reason| reason.as_str().to_owned()),
            assurance: result.assurance,
            containment: containment.transpose()?,
            exit_code: result.exit_code.map(i64::from),
            ..HooksTestResult::new(
                result.hook_ref,
                result.delivery_id,
                result.event,
                result.matched,
                outcome,
                word(result.completion.as_str())?,
                result.duration_ms,
                self.clock.iso_now(),
            )
        })
    }

    /// `hooks.deliveries.retry` (2.134): a failed delivery back to pending under its own id.
    pub async fn retry(
        &self,
        params: HooksDeliveriesRetryParams,
        run_visible: Option<&HookRunVisibility>,
    ) -> Result<HooksDeliveriesRetryResult> {
        let Some(journal) = &self.acts()?.journal else {
            return Err(unsupported("this daemon has no hook journal"));
        };
        let id = params.delivery_id;
        let mut deliveries = visible_deliveries(&**journal, run_visible).await?.into_iter();
        let Some(delivery) = deliveries.find(|candidate| candidate.delivery_id == id) else {
            return Err(refused("delivery-unknown", "deliveryId", &id));
        };
        let (state, attempts) = (delivery.state, delivery.attempts);
        let stale = |message: String| OrreryError::new(ErrorCode::RevisionStale, message);
        if state != HookDeliveryState::Failed {
            return Err(stale(format!("delivery {id} is {state}, not failed"))
                .with_details(json!({ "deliveryId": id, "state": state.as_str() })));
        }
        if attempts >= HOOK_DELIVERY_ATTEMPTS {
            return Err(stale(format!("delivery {id} has no attempt left"))
                .with_details(json!({ "deliveryId": id, "attempts": attempts })));
        }
        let expected = HookDeliveryReopen {
            round: delivery.reopened.unwrap_or(0) + 1,
            attempts,
        };
        let options = HookJournalWriteOptions::default();
        let written = journal.reopen(&delivery.journal_id, &id, expected, options).await?;
        let as_of = self.clock.iso_now();
        if written.fresh {
            self.changed_at(as_of.clone());
        }
        Ok(HooksDeliveriesRetryResult {
            delivery: view_of(written.delivery)?,
            as_of,
        })
    }

    /// The seam `hooks.changed` is sent from.
    pub fn on_change(&self, listener: impl Fn(&HooksChange) + 'static) -> Subscription {
        self.changes.subscribe(listener)
    }

    /// Say that the hooks may have changed: a generation activated, trust changed, a delivery moved.
    pub fn changed(&self) {
        self.changed_at(self.clock.iso_now());
    }

    /// `changed`, seen at `at`.
    pub fn changed_at(&self, at: impl Into<String>) {
        self.changes.emit(&HooksChange { at: at.into() });
    }

    fn acts(&self) -> Result<&HooksActsSource> {
        let acts = self.options.acts.as_ref();
        acts.ok_or_else(|| unsupported("this daemon does not act on hooks"))
    }

    fn variables(&self, generation: &GenerationMaterial) -> HookCommandVariables {
        hook_trust_context(&generation.snapshot.config, &self.options.config_dir).variables
    }

    async fn views(
        &self,
        wanted: impl Fn(&DeclaredHook) -> bool,
        run_visible: Option<&HookRunVisibility>,
    ) -> Result<Vec<HookView>> {
        let generation = (self.options.generation)();
        let mut hooks = declared_in(&generation);
        hooks.retain(wanted);
        if hooks.is_empty() {
            return Ok(Vec::new());
        }
        let counted = hook_sources(generation.snapshot.config.hooks.as_ref());
        let variables = self.variables(&generation);
        let last = last_deliveries(self.options.journal.as_ref(), run_visible).await?;
        let mut views = Vec::with_capacity(hooks.len());
        for hook in &hooks {
            let trust = match self.options.trust.check(hook, &variables).await {
                Ok(HookTrustCheck::Trusted(_)) => HookTrustViewTrusted {}.into(),
                Ok(HookTrustCheck::Untrusted { reason, .. }) => {
                    let reason = word(reason.as_str())?;
                    HookTrustViewUntrusted { reason }.into()
                }
                Err(_) => HookTrustViewUnknown {}.into(),
            };
            let source = hook_source_of(&hook.origin);
            let mut view = view(hook, counted.contains(&source), trust)?;
            view.last_outcome = last.get(&hook.r#ref).map(outcome_of).transpose()?;
            views.push(view);
        }
        Ok(views)
    }
}

/// `HOOK_REFUSED` of the hook or delivery that `details` names, with nothing changed or run.
fn refused(reason: &str, named: &str, id: &str) -> OrreryError {
    let message = format!("refused ({reason}); nothing was changed or run");
    OrreryError::new(ErrorCode::HookRefused, message).with_details(json!({ "reason": reason, named: id }))
}

fn unsupported(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::NotSupported, message)
}

/// One of the fixed words that the journal, the runner and the wire each list for themselves.
fn word<T: FromStr<Err = UnknownValue>>(text: &str) -> Result<T> {
    text.parse().map_err(OrreryError::foreign)
}

/// Every hook the generation declares, in scope then declaration order, whatever `sources` counts.
fn declared_in(generation: &GenerationMaterial) -> Vec<DeclaredHook> {
    declared_hooks(&generation.snapshot.config, &generation.workflows)
}

/// The hook `reference` names in the generation, or `HOOK_REFUSED` (`not-declared`).
fn declared(generation: &GenerationMaterial, reference: &str) -> Result<DeclaredHook> {
    let mut hooks = declared_in(generation).into_iter();
    let found = hooks.find(|candidate| candidate.r#ref == reference);
    found.ok_or_else(|| refused("not-declared", "hookRef", reference))
}

/// A matcher as a view shows it. Validated at load against its event's: every field is a pattern or a list
/// of them, but for `followUp`, which is `true` or `false` and is shown as that word.
fn match_view(matcher: &impl Serialize) -> Result<HookMatchView> {
    let mut shown = js::to_value(matcher);
    for value in shown.as_object_mut().into_iter().flat_map(|fields| fields.values_mut()) {
        if let Json::Bool(word) = value {
            *value = word.to_string().into();
        }
    }
    js::from_value(shown).map_err(OrreryError::foreign)
}

/// `hook` as `hooks.list` shows it, but for its last outcome.
fn view(hook: &DeclaredHook, counted: bool, trust: HookTrustView) -> Result<HookView> {
    let (origin, definition) = (&hook.origin, &hook.definition);
    let matcher = definition.r#match.as_ref().map(match_view);
    Ok(HookView {
        workflow_id: origin.workflow_id().map(str::to_owned),
        node_id: origin.node_id().map(str::to_owned),
        r#match: matcher.transpose()?,
        ..HookView::new(
            hook.r#ref.clone(),
            definition.id.clone(),
            hook_source_of(origin),
            hook.source_id.clone(),
            hook_events(definition).to_vec(),
            word(hook_handler_kind(definition).as_str())?,
            definition.enabled != Some(false),
            counted,
            trust,
        )
    })
}

fn view_of(delivery: HookDelivery) -> Result<HookDeliveryView> {
    let outcome = delivery.outcome.unwrap_or_default();
    let completion = outcome.completion.map(|completion| word(completion.as_str()));
    Ok(HookDeliveryView {
        reason_code: delivery.reason.map(|reason| reason.as_str().to_owned()),
        reopened: delivery.reopened.filter(|reopened| *reopened != 0),
        run_id: delivery.run_id,
        step_run_id: delivery.step_run_id,
        not_before: delivery.not_before,
        completion: completion.transpose()?,
        assurance: outcome.assurance,
        exit_code: outcome.exit_code,
        duration_ms: outcome.duration_ms,
        ..HookDeliveryView::new(
            delivery.delivery_id,
            delivery.hook.r#ref,
            delivery.hook.id,
            delivery.event,
            word(delivery.cursor.source.as_str())?,
            word(delivery.state.as_str())?,
            delivery.attempts,
            delivery.opened_at,
            delivery.updated_at,
        )
    })
}

fn outcome_of(delivery: &HookDelivery) -> Result<HookLastOutcome> {
    Ok(HookLastOutcome {
        reason_code: delivery.reason.map(|reason| reason.as_str().to_owned()),
        run_id: delivery.run_id.clone(),
        step_run_id: delivery.step_run_id.clone(),
        ..HookLastOutcome::new(
            delivery.delivery_id.clone(),
            delivery.event,
            word(delivery.state.as_str())?,
            delivery.attempts,
            delivery.updated_at.clone(),
        )
    })
}

/// Whether the caller may read the run. A check that fails is a no.
async fn sees_run(run_visible: &HookRunVisibility, run_id: &str) -> bool {
    run_visible(run_id).await.unwrap_or(false)
}

/// Every delivery in `journal` the caller may see (all of them without `run_visible`).
async fn visible_deliveries(
    journal: &dyn HookJournal,
    run_visible: Option<&HookRunVisibility>,
) -> Result<Vec<HookDelivery>> {
    let mut runs: HashMap<String, bool> = HashMap::new();
    let mut found = Vec::new();
    for journal_id in journal.list().await? {
        // A journal that cannot be read (damaged) costs its own hooks their deliveries, nothing more.
        let Ok(deliveries) = journal.deliveries(&journal_id).await else {
            continue;
        };
        for delivery in deliveries {
            let visible = match (run_visible, &delivery.run_id) {
                (None, _) => true,
                (Some(_), None) => delivery.cursor.source == HookJournalCursorSource::Daemon,
                (Some(run_visible), Some(run_id)) => match runs.get(run_id) {
                    Some(visible) => *visible,
                    None => {
                        let visible = sees_run(run_visible, run_id).await;
                        runs.insert(run_id.clone(), visible);
                        visible
                    }
                },
            };
            if visible {
                found.push(delivery);
            }
        }
    }
    Ok(found)
}

/// Each hook's most recent delivery the caller may see, by reference.
async fn last_deliveries(
    journal: Option<&Rc<dyn HookJournal>>,
    run_visible: Option<&HookRunVisibility>,
) -> Result<HashMap<String, HookDelivery>> {
    let mut last: HashMap<String, HookDelivery> = HashMap::new();
    let Some(journal) = journal else { return Ok(last) };
    for delivery in visible_deliveries(&**journal, run_visible).await? {
        let kept = last.get(&delivery.hook.r#ref);
        if kept.is_none_or(|kept| compare(&delivery.updated_at, &kept.updated_at).is_ge()) {
            last.insert(delivery.hook.r#ref.clone(), delivery);
        }
    }
    Ok(last)
}

fn acts_of(store: &Rc<HookTrustStore>, actor: &HookActor) -> HookTrustActs {
    HookTrustActs {
        store: store.clone(),
        audit: actor.audit.clone(),
        transport: actor.transport,
        clock: None,
    }
}

/// The run a fixture's event happened in, when it names one. The fixture's text is the caller's own:
/// nothing of a run's is in it to redact.
fn fixture_event(fixture: HookTestFixture) -> Option<HookTestEvent> {
    let step = fixture.step;
    Some(HookTestEvent {
        event: LifecycleEvent::from_json(&js::to_value(&fixture.event))?,
        run: fixture.run.map(|run| HookEnvelopeScope {
            run,
            step,
            secrets: HookEnvelopeRedaction::new(|value| value),
        }),
    })
}

/// The recorded event a test names. A run the caller cannot read is answered as one with no such event.
async fn recorded_event(
    test: &HooksTestSource,
    place: HookTestRecorded,
    run_visible: Option<&HookRunVisibility>,
) -> Result<Option<HookTestRecordedEvent>> {
    if let Some(run_visible) = run_visible
        && !sees_run(run_visible, &place.run_id).await
    {
        return Ok(None);
    }
    match &test.recorded {
        Some(recorded) => recorded(place.run_id, place.seq, place.index.unwrap_or(0)).await,
        None => Ok(None),
    }
}
