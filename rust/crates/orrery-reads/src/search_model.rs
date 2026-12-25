//! The daemon's half of `search` (#255): a bounded, newest-first substring scan over event
//! text and text artifact contents. The wire contract and the decisions behind it are in
//! `packages/protocol/src/search.ts`; this file is how the scan stays inside them.
//!
//! - **One pass per run.** Each run's log is read once, front to back, through the store's own
//!   `read_range` with a `matches` test. The test collects hits as a side effect and records the
//!   `step.scheduled` events it passes, so an event hit can name its step's node and attempt
//!   without a second read of the log (`runs.get` replays all of it).
//! - **Stopping is a failure.** The store's scan has no cancel, so when the limit is reached or
//!   the deadline passes the test fails with a private mark, which `read_range` lets out after
//!   closing its file. The hits gathered so far are kept and the result says why it stopped.
//! - **Only what the reads show.** The caller's `scope` decides which runs are read at all
//!   and whether artifacts are, before anything is opened. A caller restricted to some runs
//!   searches only the one run it names, which the guard has already authorized: walking the
//!   store and asking run by run would spend the caller's deadline on hidden runs and let them
//!   change which visible hits are found and whether the result says it was cut short.
//!   Artifact bodies are read only through `artifacts.get`'s own protected read
//!   (`protected_artifact_text`): legacy-sensitive withholding before the blob is opened, then
//!   redaction, so a search cannot open, match or find what that read would withhold or hide.
//! - **The deadline is cooperative.** It is checked before each run, each event and each
//!   artifact. A storage read already in flight is not interrupted, so a slow read can carry a
//!   search past the deadline by that one read.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use orrery_auth::artifact_projection::artifact_event;
use orrery_auth::method::{SearchRuns, SearchScope};
use orrery_base::{ErrorCode, Json, OrreryError, Result};
use orrery_js::string::{index_of, is_space, len, locale_compare, slice, trim};
use orrery_model::{Artifact, OrreryEvent, OrreryEventPayload};
use orrery_protocol::generated::search::{SearchEventHitStep, SearchResultTruncated};
use orrery_protocol::{
    SEARCH_ARTIFACT_MAX_BYTES, SEARCH_DEADLINE_MS, SearchArtifactHit, SearchEventHit, SearchHit, SearchKind,
    SearchParams, SearchResult, is_text_media_type,
};
use orrery_store::{ArtifactQuery, EventRange};

use crate::eval_trials::is_eval_trial;
use crate::read_model::{ReadModel, step_run_id_of};

const EVERYTHING: SearchScope = SearchScope {
    runs: SearchRuns::All,
    artifacts: true,
};
const EXCERPT_RADIUS: usize = 80;

/// What bounds a scan in time. A test pins it to drive the deadline.
#[derive(Clone)]
pub struct SearchClock {
    /// Milliseconds now.
    pub now: Rc<dyn Fn() -> i64>,
    pub deadline_ms: i64,
}

impl Default for SearchClock {
    fn default() -> Self {
        SearchClock {
            now: Rc::new(orrery_js::date::now),
            deadline_ms: SEARCH_DEADLINE_MS,
        }
    }
}

/// Attached to the error that ends a scan early. It never leaves this file.
#[derive(Clone, Copy)]
struct Stop(SearchResultTruncated);

fn stop(why: SearchResultTruncated) -> OrreryError {
    OrreryError::plain(why.as_str()).attach(Stop(why))
}

/// One search: what it looks for, what it has found and when it has to stop.
struct Scan {
    needle: String,
    artifacts: bool,
    limit: usize,
    clock: SearchClock,
    deadline: i64,
    hits: RefCell<Vec<SearchHit>>,
}

impl Scan {
    fn check(&self) -> Result<()> {
        if self.hits.borrow().len() >= self.limit {
            return Err(stop(SearchResultTruncated::Limit));
        }
        if (self.clock.now)() > self.deadline {
            return Err(stop(SearchResultTruncated::Deadline));
        }
        Ok(())
    }

    /// The excerpt around the first match, if there is one.
    fn find(&self, text: &str) -> Option<String> {
        let at = index_of(&text.to_lowercase(), &self.needle)?;
        Some(excerpt(text, at, len(&self.needle)))
    }
}

impl ReadModel {
    /// `search` (#255): a bounded substring scan over event text and text artifacts, newest run
    /// first. `scope` is the caller's view (which runs, and whether artifacts) and is absent
    /// for a daemon that does not authenticate, which shows everything to everyone.
    ///
    /// A caller with `SearchRuns::Named` is limited to some runs: it may search only the `run_id` it
    /// names, which the guard authorized before the scan, and a search without one is refused here
    /// as well as there. `All` walks the whole store.
    pub async fn search(&self, params: &SearchParams, scope: Option<SearchScope>) -> Result<SearchResult> {
        self.search_within(params, scope, SearchClock::default()).await
    }

    pub async fn search_within(
        &self,
        params: &SearchParams,
        scope: Option<SearchScope>,
        clock: SearchClock,
    ) -> Result<SearchResult> {
        let scope = scope.unwrap_or(EVERYTHING);
        let wanted = |kind| params.kinds.as_ref().is_none_or(|kinds| kinds.contains(&kind));
        let (events, artifacts) = (
            wanted(SearchKind::Event),
            wanted(SearchKind::Artifact) && scope.artifacts,
        );
        let scan = Rc::new(Scan {
            needle: params.query.to_lowercase(),
            artifacts: scope.artifacts,
            limit: usize::try_from(params.limit).unwrap_or(0),
            deadline: (clock.now)() + clock.deadline_ms,
            clock,
            hits: RefCell::default(),
        });
        if scope.runs == SearchRuns::Named && params.run_id.is_none() {
            return Err(OrreryError::new(
                ErrorCode::RunState,
                "A caller limited to some runs searches one named run",
            ));
        }
        // `list_runs` is oldest first and ids are time-ordered; the newest run is the likeliest answer.
        let runs = match &params.run_id {
            Some(run_id) => vec![run_id.clone()],
            None => {
                let mut runs = self.orc.list_runs().await?;
                runs.reverse();
                runs
            }
        };
        let mut scanned_runs = 0;
        let store_wide = params.run_id.is_none();
        let scanned = self.scan_runs(&scan, &runs, store_wide, (events, artifacts), &mut scanned_runs);
        let truncated = match scanned.await {
            Ok(()) => None,
            Err(error) => match error.attached::<Stop>() {
                Some(Stop(why)) => Some(*why),
                None => return Err(error),
            },
        };
        Ok(SearchResult {
            hits: scan.hits.take(),
            truncated,
            scanned_runs,
            as_of: self.clock.iso_now(),
        })
    }

    async fn scan_runs(
        &self,
        scan: &Rc<Scan>,
        runs: &[String],
        store_wide: bool,
        (events, artifacts): (bool, bool),
        scanned_runs: &mut i64,
    ) -> Result<()> {
        for run_id in runs {
            scan.check()?;
            if self.orc.stores().events.last_seq(run_id).await?.is_none() {
                continue;
            }
            // Store-wide, an eval trial (#2465) is no answer: a suite's hundred alike runs would crowd out the real one.
            if store_wide && is_eval_trial(&*self.orc.stores().events, run_id).await? {
                continue;
            }
            *scanned_runs += 1;
            if events {
                self.search_events(scan, run_id).await?;
            }
            if artifacts {
                self.search_artifacts(scan, run_id).await?;
            }
        }
        Ok(())
    }

    async fn search_events(&self, scan: &Rc<Scan>, run_id: &str) -> Result<()> {
        let steps: RefCell<HashMap<String, SearchEventHitStep>> = RefCell::default();
        let (scan, run) = (scan.clone(), run_id.to_owned());
        let range = EventRange {
            matches: Some(Rc::new(move |event: &OrreryEvent| {
                scan.check()?;
                if let OrreryEventPayload::StepScheduled(step) = &event.payload {
                    let place = SearchEventHitStep {
                        node_id: step.node_id.clone(),
                        attempt: step.attempt,
                    };
                    steps.borrow_mut().insert(step.step_run_id.clone(), place);
                }
                let kind = event.event_type().as_str();
                // An artifact event is an artifact read: without `artifacts.read` it is not searched.
                if !scan.artifacts && artifact_event(kind) {
                    return Ok(false);
                }
                let text = event_text(&orrery_js::json::to_value(&event.payload));
                if let Some(excerpt) = scan.find(&text) {
                    let step = step_run_id_of(event).and_then(|id| steps.borrow().get(id).cloned());
                    scan.hits.borrow_mut().push(SearchHit::Event(SearchEventHit {
                        run_id: run.clone(),
                        seq: event.seq,
                        r#type: kind.to_owned(),
                        step,
                        excerpt,
                    }));
                }
                // Nothing is kept by the store itself: the hits are collected here.
                Ok(false)
            })),
            ..EventRange::default()
        };
        self.orc.stores().events.read_range(run_id, range).await?;
        Ok(())
    }

    async fn search_artifacts(&self, scan: &Scan, run_id: &str) -> Result<()> {
        let query = ArtifactQuery {
            run_id: Some(run_id.to_owned()),
            ..ArtifactQuery::default()
        };
        let mut artifacts: Vec<Artifact> = self.orc.stores().artifacts.list(query).await?;
        artifacts
            .retain(|artifact| is_text_media_type(&artifact.media_type) && artifact.size <= SEARCH_ARTIFACT_MAX_BYTES);
        artifacts.sort_by(|a, b| {
            locale_compare(&a.name, &b.name)
                .then(a.version.cmp(&b.version))
                .then_with(|| locale_compare(&a.id, &b.id))
        });
        for artifact in artifacts {
            scan.check()?;
            let text = match self.protected_artifact_text(&artifact).await {
                Ok(text) => text,
                // Withheld (RUN_STATE) or a body that has gone (ARTIFACT_MISSING): nothing to match,
                // as `artifacts.get` would show nothing. Anything else is a real failure.
                Err(error) if error.is(ErrorCode::RunState) || error.is(ErrorCode::ArtifactMissing) => continue,
                Err(error) => return Err(error),
            };
            let Some(excerpt) = scan.find(&text) else { continue };
            // The artifact's name as `artifacts.get` would show it (redacted where it must be).
            let name = self.public_artifact_view(&artifact).await?.name;
            scan.hits.borrow_mut().push(SearchHit::Artifact(SearchArtifactHit {
                run_id: run_id.to_owned(),
                artifact_id: artifact.id,
                name,
                version: artifact.version,
                excerpt,
            }));
        }
        Ok(())
    }
}

/// An event's words: every string in its payload, in order, except identifiers. A key ending
/// `Id` or `Ids` holds an id, and an id that happens to contain the query is not a match a
/// person was looking for, nor, for artifact links, one every reader may see.
pub fn event_text(payload: &Json) -> String {
    fn walk<'a>(value: &'a Json, key: Option<&str>, out: &mut Vec<&'a str>) {
        if key.is_some_and(|key| key.ends_with("Id") || key.ends_with("Ids")) {
            return;
        }
        match value {
            Json::String(text) => out.push(text),
            Json::Array(items) => items.iter().for_each(|item| walk(item, None, out)),
            Json::Object(fields) => fields.iter().for_each(|(key, value)| walk(value, Some(key), out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(payload, None, &mut out);
    out.join(" · ")
}

/// The match with some of its surroundings, on one line, cut on the excerpt's limit. `at` and `length`
/// count UTF-16 units.
pub fn excerpt(text: &str, at: usize, length: usize) -> String {
    let all = len(text);
    let start = at.saturating_sub(EXCERPT_RADIUS);
    let end = all.min(at + length + EXCERPT_RADIUS);
    let cut = slice(text, start as isize, Some(end as isize));
    let mut body = String::with_capacity(cut.len());
    let mut in_space = false;
    for char in cut.chars() {
        let space = is_space(char);
        if !space {
            body.push(char);
        } else if !in_space {
            body.push(' ');
        }
        in_space = space;
    }
    let before = if start > 0 { "…" } else { "" };
    let after = if end < all { "…" } else { "" };
    format!("{before}{}{after}", trim(&body))
}
