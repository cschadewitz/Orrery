//! packages/daemon/test/operator-host-resources.test.ts: the telemetry grant and the caller-scoped
//! summary boundary. The cases about the method table and the presets are orrery-auth's; those about a
//! fence that answers with a promise or no fence at all cannot be written here, because the trait says
//! what a projection has.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::FutureExt;
use futures_util::future::LocalBoxFuture;
use orrery_base::{AbortSignal, OrreryError, Promise, Result};
use orrery_js::json::stringify;
use orrery_testkit::{local, local_paused};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::*;
use crate::host_resource_fixtures::{HOST_RESOURCE_FIXTURES, host_resource_fixture, workstream_summary_fixture};
use orrery_auth::errors::code_of;
use orrery_auth::principal::{Grant, Permission, ResourceScope, RunScope, local_principal};
use orrery_protocol::host_resources::{ResourceWarningCode, resource_warnings};

const WORKSPACE: &str = "20000000-0000-4000-8000-000000000001";
const INSTANCE: &str = "10000000-0000-4000-8000-000000000001";
const UNAVAILABLE: &str = "Resource observation is unavailable; retry later";

type Answer<T> = LocalBoxFuture<'static, Result<T>>;
type Hook<T> = RefCell<Rc<dyn Fn() -> Answer<T>>>;

fn answer<T: Clone + 'static>(value: T) -> Rc<dyn Fn() -> Answer<T>> {
    Rc::new(move || {
        let value = value.clone();
        async move { Ok(value) }.boxed_local()
    })
}

struct Fixture {
    principal: RefCell<Principal>,
    clock: Cell<f64>,
    snapshot: Hook<String>,
    snapshots: Cell<usize>,
    /// Whether the daemon has an index of runs at all.
    indexed: Cell<bool>,
    enumerate: Hook<()>,
    enumerations: Cell<usize>,
    run_ids: RefCell<Vec<String>>,
    summary: Hook<String>,
    summaries: Cell<usize>,
    current: Hook<bool>,
    currents: Cell<usize>,
    publishable: RefCell<Rc<dyn Fn() -> Result<bool>>>,
    publishables: Cell<usize>,
    /// Called with how many checks there were, this one included.
    allows: RefCell<Rc<dyn Fn(usize, &str) -> Answer<bool>>>,
    allowed: Cell<usize>,
}

fn count(cell: &Cell<usize>) -> usize {
    cell.set(cell.get() + 1);
    cell.get()
}

struct Source(Rc<Fixture>);
struct Access(Rc<Fixture>);
struct Projection(Rc<Fixture>);

#[async_trait(?Send)]
impl HostResourceReadSource for Source {
    async fn snapshot(&self, _: &AbortSignal) -> SourceResult<String> {
        count(&self.0.snapshots);
        let read = (self.0.snapshot.borrow())();
        read.await
    }
    fn workstream_source(&self) -> Option<&dyn WorkstreamSource> {
        self.0.indexed.get().then_some(self)
    }
}

#[async_trait(?Send)]
impl WorkstreamSource for Source {
    async fn workstreams(
        &self,
        _: &Principal,
        _: &AbortSignal,
    ) -> SourceResult<Rc<dyn AuthorizedWorkstreamProjection>> {
        count(&self.0.enumerations);
        let read = (self.0.enumerate.borrow())();
        read.await?;
        Ok(Rc::new(Projection(self.0.clone())))
    }
}

#[async_trait(?Send)]
impl AuthorizedWorkstreamProjection for Projection {
    fn run_ids(&self) -> Vec<String> {
        self.0.run_ids.borrow().clone()
    }
    async fn read(&self, _: &AbortSignal) -> SourceResult<String> {
        count(&self.0.summaries);
        let read = (self.0.summary.borrow())();
        read.await
    }
    async fn current(&self, _: &AbortSignal) -> SourceResult<bool> {
        count(&self.0.currents);
        let read = (self.0.current.borrow())();
        read.await
    }
    fn publishable(&self) -> SourceResult<bool> {
        count(&self.0.publishables);
        let publishable = self.0.publishable.borrow().clone();
        publishable()
    }
}

#[async_trait(?Send)]
impl HostResourceReadAccess for Access {
    fn current(&self) -> Result<Rc<Principal>> {
        Ok(Rc::new(self.0.principal.borrow().clone()))
    }
    async fn allows_run(&self, _: &Principal, run_id: &str) -> Result<bool> {
        let calls = count(&self.0.allowed);
        let read = (self.0.allows.borrow())(calls, run_id);
        read.await
    }
}

struct Setup {
    f: Rc<Fixture>,
    model: Rc<HostResourceReadModel>,
}

fn setup() -> Setup {
    setup_with(&[Permission::HostTelemetryRead, Permission::RunsRead])
}

fn setup_with(permissions: &[Permission]) -> Setup {
    let f = Rc::new(Fixture {
        principal: RefCell::new(Principal {
            id: "caller".to_owned(),
            kind: PrincipalKind::Credential,
            credential_id: Some("test-id".to_owned()),
            permissions: permissions.iter().copied().collect(),
            scope: ResourceScope {
                workflows: Grant::Only(vec!["allowed".to_owned()]),
                runs: RunScope::Owned,
                plans: None,
            },
            ..local_principal()
        }),
        clock: Cell::new(0.0),
        snapshot: RefCell::new(answer(stringify(&host_resource_fixture("healthy")))),
        snapshots: Cell::default(),
        indexed: Cell::new(true),
        enumerate: RefCell::new(answer(())),
        enumerations: Cell::default(),
        run_ids: RefCell::new(["root", "child", "parked", "uncertain"].map(str::to_owned).to_vec()),
        summary: RefCell::new(answer(stringify(&workstream_summary_fixture("active")))),
        summaries: Cell::default(),
        current: RefCell::new(answer(true)),
        currents: Cell::default(),
        publishable: RefCell::new(Rc::new(|| Ok(true))),
        publishables: Cell::default(),
        allows: RefCell::new(Rc::new(|_, _| async { Ok(true) }.boxed_local())),
        allowed: Cell::default(),
    });
    let target = OperatorTarget {
        workspace_id: WORKSPACE.to_owned(),
        instance_id: INSTANCE.to_owned(),
    };
    let (mono, wall) = (f.clone(), f.clone());
    let started = orrery_js::date::parse(&host_resource_fixture("healthy").collected_at).unwrap() as f64;
    let model = HostResourceReadModel::with_clocks(
        target,
        Rc::new(Source(f.clone())),
        Rc::new(move || mono.clock.get()),
        Rc::new(move || started + wall.clock.get()),
    );
    Setup {
        f,
        model: Rc::new(model),
    }
}

fn request() -> Value {
    json!({"target": {"workspaceId": WORKSPACE, "instanceId": INSTANCE}})
}

impl Setup {
    async fn ask(&self, raw: Value) -> Result<HostResourceSnapshot> {
        let published = self.model.read(raw, Rc::new(Access(self.f.clone()))).await?;
        Ok(published.result)
    }
    async fn read(&self) -> Result<HostResourceSnapshot> {
        self.ask(request()).await
    }
    async fn refused(&self) -> OrreryError {
        self.read().await.expect_err("a refusal")
    }
    fn host(&self, snapshot: &HostResourceSnapshot) {
        *self.f.snapshot.borrow_mut() = answer(stringify(snapshot));
    }
    fn elapse(&self, ms: f64) {
        self.f.elapse(ms);
    }
    fn advance(&self) {
        self.elapse(HOST_RESOURCE_LIMITS.refresh_ms as f64);
    }
}

impl Fixture {
    fn elapse(&self, ms: f64) {
        self.clock.set(self.clock.get() + ms);
    }
    fn revoke(&self) {
        self.principal.borrow_mut().permissions.clear();
    }
}

fn other_uuid() -> String {
    orrery_sys::crypto::random_uuid()
}

#[test]
fn denies_before_invalid_input_diagnostics_and_before_either_source_runs() {
    local(async {
        let s = setup_with(&[Permission::RunsRead]);
        let error = s.ask(json!({"host": "SECRET"})).await.unwrap_err();
        assert_eq!(code_of(&error), "AUTH_FORBIDDEN");
        assert_eq!((s.f.snapshots.get(), s.f.enumerations.get()), (0, 0));
        let s = setup();
        s.f.principal.borrow_mut().kind = PrincipalKind::Local;
        assert_eq!(code_of(&s.refused().await), "AUTH_REQUIRED");
    });
}

#[test]
fn refuses_arbitrary_selectors_before_source_work() {
    local(async {
        for selector in ["host", "path", "pid", "url", "mount", "refresh", "runId", "principal"] {
            let s = setup();
            let mut raw = request();
            raw[selector] = json!("SECRET");
            let error = s.ask(raw).await.unwrap_err();
            assert_eq!(code_of(&error), "PROTOCOL_MESSAGE");
            assert_eq!(s.f.snapshots.get(), 0);
        }
    });
}

#[test]
fn preserves_exact_host_metrics_and_warnings_without_run_scope() {
    local(async {
        for kind in HOST_RESOURCE_FIXTURES {
            let s = setup_with(&[Permission::HostTelemetryRead]);
            s.host(&host_resource_fixture(kind));
            let expected = host_resources_for_reader(host_resource_fixture(kind), None);
            assert_eq!(s.read().await.unwrap(), expected, "{kind}");
            assert_eq!((s.f.enumerations.get(), s.f.allowed.get()), (0, 0));
        }
    });
}

#[test]
fn sends_windows_and_macos_cpu_and_memory_to_a_client_that_names_2_200() {
    local(async {
        for kind in ["windows", "macos"] {
            let s = setup_with(&[Permission::HostTelemetryRead]);
            s.host(&host_resource_fixture(kind));
            let mut raw = request();
            raw["protocol"] = json!({"major": 2, "minor": 200});
            assert_eq!(s.ask(raw).await.unwrap(), host_resource_fixture(kind));
            s.advance();
            let older = s.read().await.unwrap();
            assert_eq!(older, host_resources_for_reader(host_resource_fixture(kind), None));
            assert_eq!(
                serde_json::to_value(&older.cpu).unwrap(),
                json!({"status": "unsupported", "source": "linux-proc-stat", "reason": "unsupported-platform"})
            );
            let mut raw = request();
            raw["protocol"] = json!("2.200");
            assert_eq!(code_of(&s.ask(raw).await.unwrap_err()), "PROTOCOL_MESSAGE");
        }
    });
}

#[test]
fn discards_supplied_aggregate_counts_and_never_calls_a_summary_source_without_runs_read() {
    local(async {
        let s = setup_with(&[Permission::HostTelemetryRead]);
        let mut snapshot = serde_json::to_value(host_resource_fixture("healthy")).unwrap();
        snapshot["workstreams"] = serde_json::to_value(workstream_summary_fixture("active")).unwrap();
        snapshot["workstreams"]["value"]["scope"] = json!("authorized-aggregate");
        *s.f.snapshot.borrow_mut() = answer(snapshot.to_string());
        let denied = host_resource_fixture("healthy").workstreams;
        assert_eq!(s.read().await.unwrap().workstreams, denied);
        assert_eq!(s.f.enumerations.get(), 0);
    });
}

#[test]
fn uses_unknown_coverage_never_fabricated_emptiness_without_a_scoped_index() {
    local(async {
        let s = setup();
        s.f.indexed.set(false);
        let workstreams = s.read().await.unwrap().workstreams;
        assert_eq!(
            serde_json::to_value(workstreams).unwrap(),
            json!({"status": "unavailable", "source": "runtime-ownership", "reason": "scope-unverified"})
        );
    });
}

#[test]
fn preserves_the_authorized_shared_summary() {
    local(async {
        for kind in ["active", "empty", "partial", "denied"] {
            let s = setup();
            let summary = workstream_summary_fixture(kind);
            *s.f.summary.borrow_mut() = answer(stringify(&summary));
            assert_eq!(s.read().await.unwrap().workstreams, summary);
            assert_eq!(s.f.allowed.get(), 8);
        }
    });
}

#[test]
fn refuses_hidden_or_missing_work_before_reading_any_summary() {
    local(async {
        for id in ["hidden", "missing"] {
            let s = setup();
            *s.f.run_ids.borrow_mut() = vec![id.to_owned()];
            *s.f.allows.borrow_mut() = Rc::new(|_, _| async { Ok(false) }.boxed_local());
            let error = s.refused().await;
            assert_eq!(
                (code_of(&error).as_str(), error.message()),
                ("AUTH_FORBIDDEN", "not permitted")
            );
            assert_eq!((s.f.summaries.get(), s.f.currents.get()), (0, 0));
        }
    });
}

#[test]
fn discards_results_when_credentials_are_revoked_during_an_await() {
    /// Waits until the test lets it go on, and then has nothing to say.
    fn pause<T: 'static>(started: &Cell<bool>, blocked: &Promise<()>) -> Answer<T> {
        started.set(true);
        let blocked = blocked.clone();
        async move {
            blocked.await;
            Err(OrreryError::plain("SECRET"))
        }
        .boxed_local()
    }
    local(async {
        for stage in ["host", "enumerate", "summary", "revision", "resource", "final-resource"] {
            let s = setup();
            let started = Rc::new(Cell::new(false));
            let (blocked, release) = Promise::with_resolver();
            let (at, until) = (started.clone(), blocked.clone());
            match stage {
                "host" => *s.f.snapshot.borrow_mut() = Rc::new(move || pause(&at, &until)),
                "enumerate" => *s.f.enumerate.borrow_mut() = Rc::new(move || pause(&at, &until)),
                "summary" => *s.f.summary.borrow_mut() = Rc::new(move || pause(&at, &until)),
                "revision" => *s.f.current.borrow_mut() = Rc::new(move || pause(&at, &until)),
                _ => {
                    let paused = if stage == "resource" { 1 } else { 8 };
                    *s.f.allows.borrow_mut() = Rc::new(move |calls, _| match calls == paused {
                        true => pause(&at, &until),
                        false => async { Ok(true) }.boxed_local(),
                    });
                }
            }
            let revoke = async {
                orrery_testkit::until(|| started.get()).await;
                s.f.revoke();
                release.resolve(());
            };
            let (error, ()) = tokio::join!(s.refused(), revoke);
            assert_eq!(code_of(&error), "AUTH_FORBIDDEN", "{stage}");
        }
    });
}

#[test]
fn rejects_replacement_of_the_caller_while_the_host_read_awaits() {
    local(async {
        for kind in ["scope", "identity", "credential"] {
            let s = setup();
            let f = s.f.clone();
            *s.f.snapshot.borrow_mut() = Rc::new(move || {
                let mut principal = f.principal.borrow_mut();
                match kind {
                    "scope" => {
                        principal.scope = ResourceScope {
                            workflows: Grant::All,
                            runs: RunScope::All,
                            plans: None,
                        };
                    }
                    "identity" => principal.id = "owner".to_owned(),
                    _ => principal.credential_id = Some("different".to_owned()),
                }
                async { Ok(stringify(&host_resource_fixture("healthy"))) }.boxed_local()
            });
            assert_eq!(code_of(&s.refused().await), "AUTH_FORBIDDEN", "{kind}");
        }
    });
}

#[test]
fn rechecks_resource_authority_after_summary_read_and_rejects_stale_index_evidence() {
    local(async {
        let s = setup();
        *s.f.allows.borrow_mut() = Rc::new(|calls, _| async move { Ok(calls <= 4) }.boxed_local());
        assert_eq!(code_of(&s.refused().await), "AUTH_FORBIDDEN");
        assert_eq!(s.f.summaries.get(), 1);
        let s = setup();
        *s.f.current.borrow_mut() = answer(false);
        assert_eq!(code_of(&s.refused().await), "RUN_STATE");
    });
}

#[test]
fn fences_changes_during_a_later_final_check_without_changing_the_credential() {
    local(async {
        for kind in ["ownership", "visibility", "lineage", "coverage"] {
            let s = setup();
            let owned: HashSet<String> = s.f.run_ids.borrow().iter().cloned().collect();
            let owned = Rc::new(RefCell::new(owned));
            let valid = Rc::new(Cell::new(true));
            let (own, still, f) = (owned.clone(), valid.clone(), Rc::downgrade(&s.f));
            *s.f.publishable.borrow_mut() = Rc::new(move || {
                let ids = f.upgrade().expect("the fixture").run_ids.borrow().clone();
                Ok(still.get() && ids.iter().all(|id| own.borrow().contains(id)))
            });
            *s.f.allows.borrow_mut() = Rc::new(move |calls, id| {
                if calls == 8 && kind == "ownership" {
                    owned.borrow_mut().remove("root");
                } else if calls == 8 {
                    valid.set(false);
                }
                let allowed = owned.borrow().contains(id);
                async move { Ok(allowed) }.boxed_local()
            });
            assert_eq!(code_of(&s.refused().await), "RUN_STATE", "{kind}");
            let calls = (s.f.allowed.get(), s.f.currents.get(), s.f.publishables.get());
            assert_eq!(calls, (8, 1, 1));
        }
    });
}

#[test]
fn checks_the_fence_after_the_operation_settles_and_sanitizes_its_failures() {
    local(async {
        let s = setup();
        *s.f.publishable.borrow_mut() = Rc::new(|| Err(OrreryError::plain("SECRET ownership index")));
        let error = s.refused().await;
        assert_eq!(
            (code_of(&error).as_str(), error.message()),
            ("NOT_SUPPORTED", UNAVAILABLE)
        );
        let s = setup();
        let valid = Rc::new(Cell::new(true));
        let still = valid.clone();
        *s.f.allows.borrow_mut() = Rc::new(move |calls, _| {
            if calls == 8 {
                let valid = valid.clone();
                orrery_base::spawn(async move { valid.set(false) });
            }
            async { Ok(true) }.boxed_local()
        });
        *s.f.publishable.borrow_mut() = Rc::new(move || Ok(still.get()));
        assert_eq!(code_of(&s.refused().await), "RUN_STATE");
    });
}

#[test]
fn the_fence_holds_until_the_response_is_written() {
    local(async {
        let s = setup();
        let access = Rc::new(Access(s.f.clone()));
        let published = s.model.read(request(), access).await.unwrap();
        (published.fence)().unwrap();
        *s.f.publishable.borrow_mut() = Rc::new(|| Ok(false));
        assert_eq!(code_of(&(published.fence)().unwrap_err()), "RUN_STATE");
        *s.f.publishable.borrow_mut() = Rc::new(|| Ok(true));
        s.f.revoke();
        assert_eq!(code_of(&(published.fence)().unwrap_err()), "AUTH_FORBIDDEN");
    });
}

fn later(ms: f64, f: &Rc<Fixture>) -> Rc<dyn Fn() -> Answer<bool>> {
    let f = f.clone();
    Rc::new(move || {
        f.elapse(ms);
        async { Ok(true) }.boxed_local()
    })
}

fn observed(at: &str) -> WorkstreamSummary {
    let mut summary = workstream_summary_fixture("active");
    if let ResourceMetric::Available { observed_at, .. } = &mut summary {
        *observed_at = at.to_owned();
    }
    summary
}

#[test]
fn composes_a_genuinely_later_summary_through_the_final_checks_without_renewing_observations() {
    local(async {
        let s = setup();
        let summary = observed("2026-10-04T12:00:00.001Z");
        let (f, text) = (s.f.clone(), stringify(&summary));
        *s.f.summary.borrow_mut() = Rc::new(move || {
            f.elapse(1.0);
            let text = text.clone();
            async move { Ok(text) }.boxed_local()
        });
        *s.f.current.borrow_mut() = later(5.0, &s.f);
        let result = s.read().await.unwrap();
        assert_eq!(result.collected_at, "2026-10-04T12:00:00.006Z");
        assert_eq!(result.age_ms, 6.0);
        let cpu = serde_json::to_value(&result.cpu).unwrap();
        assert_eq!(cpu["observedAt"], json!("2026-10-04T12:00:00.000Z"));
        assert_eq!(cpu["ageMs"], json!(6.0));
        let mut aged = serde_json::to_value(&summary).unwrap();
        aged["ageMs"] = json!(5.0);
        assert_eq!(serde_json::to_value(&result.workstreams).unwrap(), aged);
    });
}

#[test]
fn ages_expiring_host_observations_and_warnings_during_summary_composition() {
    local(async {
        let s = setup();
        let mut host = host_resource_fixture("pressure");
        if let ResourceMetric::Available { age_ms, .. } = &mut host.cpu {
            *age_ms = 14999.0;
        }
        s.host(&host);
        *s.f.current.borrow_mut() = later(2.0, &s.f);
        let result = s.read().await.unwrap();
        let cpu = serde_json::to_value(&result.cpu).unwrap();
        assert_eq!(
            (&cpu["status"], &cpu["reason"], &cpu["ageMs"]),
            (&json!("stale"), &json!("expired"), &json!(15001.0))
        );
        assert_eq!(cpu["observedAt"], json!(host.collected_at));
        let codes: Vec<_> = result.warnings.iter().map(|warning| warning.code).collect();
        assert!(!codes.contains(&ResourceWarningCode::CpuPressure));
        assert!(codes.contains(&ResourceWarningCode::StaleData));
    });
}

#[test]
fn keeps_future_summary_timestamps_invalid_rather_than_rewriting_their_observation_time() {
    local(async {
        let s = setup();
        *s.f.summary.borrow_mut() = answer(stringify(&observed("2026-10-04T12:00:01.000Z")));
        assert_eq!(code_of(&s.refused().await), "PROTOCOL_MESSAGE");
    });
}

#[test]
fn rejects_malformed_oversized_or_contradictory_host_json_without_its_contents() {
    local(async {
        let mut contradictory = host_resource_fixture("healthy");
        contradictory.warnings = Vec::new();
        contradictory.cpu = host_resource_fixture("pressure").cpu;
        for raw in [
            "not-json".to_owned(),
            "null".to_owned(),
            json!({"privatePath": "/SECRET"}).to_string(),
            " ".repeat(32769),
            stringify(&contradictory),
        ] {
            let s = setup();
            *s.f.snapshot.borrow_mut() = answer(raw);
            let error = s.refused().await;
            assert_eq!(code_of(&error), "PROTOCOL_MESSAGE");
            assert_eq!(error.message(), "Invalid or oversized resource observation");
        }
    });
}

#[test]
fn rejects_unfit_workstream_data() {
    local(async {
        for kind in ["aggregate", "count", "sum", "malformed", "oversized", "source"] {
            let s = setup();
            let mut summary = serde_json::to_value(workstream_summary_fixture("active")).unwrap();
            match kind {
                "aggregate" => summary["value"]["scope"] = json!("authorized-aggregate"),
                "count" => summary["value"]["activeRoots"] = json!(1001),
                "sum" => summary["value"]["waitingRuns"] = json!(orrery_js::number::MAX_SAFE_INTEGER),
                "source" => summary["source"] = json!("none"),
                _ => {}
            }
            *s.f.summary.borrow_mut() = answer(match kind {
                "malformed" => "null".to_owned(),
                "oversized" => " ".repeat(32769),
                _ => summary.to_string(),
            });
            assert_eq!(code_of(&s.refused().await), "PROTOCOL_MESSAGE", "{kind}");
        }
    });
}

#[test]
fn bounds_authorized_enumeration_before_reading_counts() {
    local(async {
        let many = vec!["run".to_owned(); 1001];
        let twice = vec!["duplicate".to_owned(); 2];
        for ids in [many, twice, vec!["x".repeat(257)], vec![String::new()]] {
            let s = setup();
            *s.f.run_ids.borrow_mut() = ids;
            assert_eq!(code_of(&s.refused().await), "PROTOCOL_MESSAGE");
            assert_eq!(s.f.summaries.get(), 0);
        }
    });
}

#[test]
fn sanitizes_source_failures_and_still_gives_revocation_priority_on_a_failed_await() {
    local(async {
        let s = setup();
        let failing: Rc<dyn Fn() -> Answer<String>> =
            Rc::new(|| async { Err(OrreryError::plain("SECRET /private/path token")) }.boxed_local());
        *s.f.snapshot.borrow_mut() = failing.clone();
        let error = s.refused().await;
        assert_eq!(
            (code_of(&error).as_str(), error.message()),
            ("NOT_SUPPORTED", UNAVAILABLE)
        );
        s.advance();
        let f = s.f.clone();
        *s.f.snapshot.borrow_mut() = Rc::new(move || {
            f.revoke();
            failing()
        });
        assert_eq!(code_of(&s.refused().await), "AUTH_FORBIDDEN");
    });
}

#[test]
fn rejects_stale_request_and_response_targets_before_publishing() {
    local(async {
        let s = setup();
        let mut raw = request();
        raw["target"]["instanceId"] = json!(other_uuid());
        assert_eq!(code_of(&s.ask(raw).await.unwrap_err()), "RUN_STATE");
        assert_eq!(s.f.snapshots.get(), 0);
        let mut host = host_resource_fixture("healthy");
        host.daemon_instance_id = other_uuid();
        s.host(&host);
        assert_eq!(code_of(&s.refused().await), "RUN_STATE");
    });
}

fn set_boot(snapshot: &mut HostResourceSnapshot, id: String) {
    if let ResourceMetric::Available { value, .. } = &mut snapshot.boot_id {
        *value = id;
    }
}

#[test]
fn rejects_changes_of_the_host_on_the_same_daemon_instance() {
    local(async {
        for kind in ["boot", "host", "rewind"] {
            let s = setup_with(&[Permission::HostTelemetryRead]);
            s.read().await.unwrap();
            s.advance();
            let mut snapshot = host_resource_fixture("healthy");
            match kind {
                "host" => snapshot.host_id = other_uuid(),
                "boot" => set_boot(&mut snapshot, other_uuid()),
                _ => snapshot.sequence = 0,
            }
            s.host(&snapshot);
            assert_eq!(code_of(&s.refused().await), "RUN_STATE", "{kind}");
        }
    });
}

#[test]
fn retains_known_boot_provenance_through_an_unavailable_reading_before_a_replacement() {
    local(async {
        for stale in [false, true] {
            let s = setup_with(&[Permission::HostTelemetryRead]);
            s.read().await.unwrap();
            s.advance();
            let mut missing = host_resource_fixture("healthy");
            missing.sequence = 2;
            missing.boot_id = ResourceMetric::Unavailable {
                source: ResourceSource::LinuxBootId,
                reason: ResourceReason::SourceFailed,
            };
            missing.warnings = resource_warnings(&missing);
            s.host(&missing);
            assert_eq!(s.read().await.unwrap().boot_id, missing.boot_id);
            s.advance();
            let mut replacement = host_resource_fixture("healthy");
            replacement.sequence = 3;
            set_boot(&mut replacement, other_uuid());
            if stale {
                let mut boot = serde_json::to_value(&replacement.boot_id).unwrap();
                boot["status"] = json!("stale");
                boot["reason"] = json!("source-failed");
                replacement.boot_id = serde_json::from_value(boot).unwrap();
            }
            replacement.warnings = resource_warnings(&replacement);
            s.host(&replacement);
            assert_eq!(code_of(&s.refused().await), "RUN_STATE");
            s.advance();
            let mut same_boot = host_resource_fixture("healthy");
            same_boot.sequence = 3;
            s.host(&same_boot);
            assert_eq!(s.read().await.unwrap(), same_boot);
        }
    });
}

#[test]
fn bounds_refresh_and_retains_the_occupied_slot_after_a_timeout_with_ignored_cancellation() {
    local_paused(async {
        let s = setup_with(&[Permission::HostTelemetryRead]);
        let healthy = stringify(&host_resource_fixture("healthy"));
        let (pending, resolver) = Promise::with_resolver();
        *s.f.snapshot.borrow_mut() = Rc::new(move || pending.clone().boxed_local());
        let started = tokio::time::Instant::now();
        assert_eq!(code_of(&s.refused().await), "NOT_SUPPORTED");
        assert!(started.elapsed() >= Duration::from_secs(1));
        s.advance();
        assert_eq!(code_of(&s.refused().await), "NOT_SUPPORTED");
        assert_eq!(s.f.snapshots.get(), 1);
        resolver.resolve(Ok(healthy.clone()));
        tokio::time::sleep(Duration::from_millis(1)).await;
        *s.f.snapshot.borrow_mut() = answer(healthy);
        s.read().await.unwrap();
        assert_eq!(code_of(&s.refused().await), "NOT_SUPPORTED");
        assert_eq!(s.f.snapshots.get(), 2);
    });
}
