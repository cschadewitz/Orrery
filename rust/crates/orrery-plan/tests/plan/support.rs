//! What the plan tests share.

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::{Clock, FakeClock, OrreryError};
use orrery_js::json::{self, Value, json, to_value};
use orrery_js::regexp::RegExp;
use orrery_model::{Artifact, Plan, PlanOrigin, PlanOriginKind, Run, RunStatus, WorkItem};
use orrery_plan::{
    EnsurePlanInput, PlanDefaults, PlanService, PlanServiceOptions, RegisterInput, RegisterResult, ScheduleOptions,
};
use orrery_store::{Stores, memory_stores};
use serde::Serialize;
use tokio::time::Instant;

/// The wall clock of a test whose timers are stopped: both move together, as `vi.useFakeTimers()` has them.
/// Only a machine that sleeps, or a clock that is set, parts the two: `jump`.
pub struct TimerClock {
    started: Instant,
    jumped: Cell<i64>,
}

impl TimerClock {
    pub fn new() -> Self {
        TimerClock {
            started: Instant::now(),
            jumped: Cell::new(0),
        }
    }

    pub fn jump(&self, ms: i64) {
        self.jumped.set(self.jumped.get() + ms);
    }
}

impl Clock for TimerClock {
    fn now(&self) -> i64 {
        1_767_225_600_000 + i64::try_from(self.started.elapsed().as_millis()).unwrap() + self.jumped.get()
    }
}

pub struct Fixture {
    pub clock: Rc<FakeClock>,
    pub stores: Rc<Stores>,
    pub plan: PlanService,
}

pub fn make() -> Fixture {
    make_over(|_| {})
}

/// `make`, with some of its stores changed.
pub fn make_over(change: impl FnOnce(&mut Stores)) -> Fixture {
    let clock = Rc::new(FakeClock::new());
    let as_clock: Rc<dyn Clock> = clock.clone();
    let mut stores = memory_stores(Some(as_clock.clone()));
    change(&mut stores);
    let stores = Rc::new(stores);
    let mut options = PlanServiceOptions::new(stores.clone());
    options.clock = Some(as_clock);
    options.defaults = PlanDefaults {
        plan_key: "roadmap".to_owned(),
        plan_name: "Roadmap".to_owned(),
        ..PlanDefaults::default()
    };
    let plan = PlanService::new(options);
    Fixture { clock, stores, plan }
}

pub fn origin(kind: PlanOriginKind) -> PlanOrigin {
    PlanOrigin::new(kind)
}

pub fn system() -> PlanOrigin {
    origin(PlanOriginKind::System)
}

pub fn human() -> PlanOrigin {
    let mut human = origin(PlanOriginKind::Human);
    human.actor = Some("test".to_owned());
    human
}

impl Fixture {
    /// `plan.ensurePlan({ key, requestId })`
    pub async fn ensure(&self, key: &str, request_id: Option<&str>) -> Plan {
        let input = EnsurePlanInput {
            key: Some(key.to_owned()),
            request_id: request_id.map(str::to_owned),
            ..EnsurePlanInput::default()
        };
        self.plan.ensure_plan(input, &system()).await.unwrap()
    }

    /// `plan.registerWorkItems(planId, input, { kind: "decomposition" })`
    pub async fn register(&self, plan: &Plan, input: Value) -> RegisterResult {
        self.try_register(plan, input).await.unwrap()
    }

    pub async fn try_register(&self, plan: &Plan, input: Value) -> Result<RegisterResult, OrreryError> {
        let list = |name: &str| input[name].as_array().cloned().unwrap_or_default();
        let input = RegisterInput {
            request_id: input["requestId"].as_str().expect("a request id").to_owned(),
            items: list("items"),
            risks: list("risks"),
            decisions: list("decisions"),
        };
        let origin = origin(PlanOriginKind::Decomposition);
        self.plan.register_work_items(&plan.id, input, &origin).await
    }

    pub async fn snapshot(&self, plan: &Plan) -> Value {
        to_value(&self.plan.snapshot(&plan.id).await.unwrap())
    }

    pub async fn schedule(&self, plan: &Plan) -> orrery_core::plan::Schedule {
        self.plan.schedule(&plan.id, ScheduleOptions::default()).await.unwrap()
    }

    pub async fn compact(&self, plan: &Plan) -> Value {
        let compact = self.plan.compact_schedule(&plan.id, ScheduleOptions::default()).await;
        to_value(&compact.unwrap())
    }

    /// The journal's entries of one type, or all of them.
    pub async fn journal(&self, plan: &Plan, kind: Option<&str>) -> Vec<Value> {
        let journal = self.plan.journal_of(&plan.id).await.unwrap();
        let mut entries: Vec<Value> = journal.iter().map(to_value).collect();
        entries.retain(|entry| kind.is_none_or(|kind| entry["type"] == kind));
        entries
    }
}

pub fn art(id: &str, kind: &str, data: Value) -> Artifact {
    art_of(id, kind, data, "run_x")
}

pub fn art_of(id: &str, kind: &str, data: Value, run_id: &str) -> Artifact {
    let artifact = json!({
        "id": id,
        "kind": kind,
        "name": kind,
        "mediaType": "text/markdown",
        "contentHash": id,
        "size": 1,
        "version": 1,
        "producedBy": { "runId": run_id },
        "parents": [],
        "data": data,
        "createdAt": "t",
    });
    json::from_value(artifact).expect("an artifact")
}

/// The run that the TypeScript tests describe by its ids.
pub fn run_of(id: &str, item: Option<&WorkItem>, request_id: &str) -> Run {
    let workspace = json::from_value(json!({ "hostId": "local", "cwd": "/w" })).expect("a workspace");
    let mut run = Run::new(
        id.to_owned(),
        "wf".to_owned(),
        "1".to_owned(),
        RunStatus::Running,
        workspace,
        "t".to_owned(),
    );
    run.work_item_id = item.map(|item| item.id.clone());
    run.request_id = Some(request_id.to_owned());
    run
}

/// `items.map((item) => item[field])` as text.
pub fn pluck<T: Serialize>(items: &[T], field: &str) -> Vec<String> {
    let text = |item: &T| to_value(item)[field].as_str().unwrap_or("undefined").to_owned();
    items.iter().map(text).collect()
}

/// `list.map((item) => item[field])` of a list in JSON.
pub fn fields(list: &Value, field: &str) -> Vec<String> {
    pluck(list.as_array().expect("a list"), field)
}

/// The entry of a JSON list whose `field` is `value`.
pub fn entry<'a>(list: &'a Value, field: &str, value: &str) -> &'a Value {
    let found = list
        .as_array()
        .expect("a list")
        .iter()
        .find(|entry| entry[field] == value);
    found.unwrap_or_else(|| panic!("no {field} {value} in {list:#}"))
}

/// `expect(actual).toMatchObject(expected)`: every field that `expected` has, at every depth.
#[track_caller]
pub fn assert_like(actual: &impl Serialize, expected: Value) {
    let actual = to_value(actual);
    if let Some(at) = unlike(&actual, &expected, "$") {
        panic!("{at}\nin {actual:#}\nnot like {expected:#}");
    }
}

/// `expect(list).toEqual(expect.arrayContaining([expect.objectContaining(expected)]))`
#[track_caller]
pub fn assert_holds(list: &[Value], expected: Value) {
    let found = list.iter().any(|entry| unlike(entry, &expected, "$").is_none());
    assert!(found, "nothing like {expected:#}\nin {list:#?}");
}

fn unlike(actual: &Value, expected: &Value, at: &str) -> Option<String> {
    match (actual, expected) {
        (Value::Object(actual), Value::Object(expected)) => expected.iter().find_map(|(key, expected)| {
            let at = format!("{at}.{key}");
            match actual.get(key) {
                Some(actual) => unlike(actual, expected, &at),
                None => Some(format!("{at} is missing")),
            }
        }),
        (Value::Array(actual), Value::Array(expected)) => {
            if actual.len() != expected.len() {
                return Some(format!("{at} holds {} and not {}", actual.len(), expected.len()));
            }
            let pairs = actual.iter().zip(expected).enumerate();
            pairs
                .filter_map(|(index, (actual, expected))| unlike(actual, expected, &format!("{at}[{index}]")))
                .next()
        }
        _ if actual == expected => None,
        _ => Some(format!("{at} is {actual} and not {expected}")),
    }
}

/// `expect(text).toMatch(pattern)`
#[track_caller]
pub fn assert_matches(text: &str, pattern: &str) {
    assert!(matches(text, pattern), "{text:?} does not match {pattern}");
}

pub fn matches(text: &str, pattern: &str) -> bool {
    RegExp::new(pattern, "").expect("a pattern").test(text)
}

/// `await expect(work).rejects.toThrow(pattern)`
#[track_caller]
pub fn assert_refused<T: std::fmt::Debug>(result: Result<T, OrreryError>, pattern: &str) {
    assert_matches(result.expect_err("a refusal").message(), pattern);
}
