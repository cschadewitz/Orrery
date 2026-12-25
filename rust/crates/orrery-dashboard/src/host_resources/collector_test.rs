//! packages/daemon/test/host-resources-collector.test.ts, and the part of host-resources-mount.test.ts
//! that needs no server: deterministic collector, source-boundary, pressure, reset and privacy checks.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::FutureExt;
use futures_util::future::LocalBoxFuture;
use orrery_base::{AbortSignal, Promise};
use orrery_testkit::{local, local_paused};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::*;
use orrery_protocol::host_resources::{
    CgroupScope, ResourceCpuLimit, ResourceMemoryLimit, ResourceWarningCode, ResourceWarningMetric,
};

const DAEMON: &str = "10000000-0000-4000-8000-000000000001";
const BOOT: &str = "10000000-0000-4000-8000-000000000002";
const LEAF: &str = "/sys/fs/cgroup/parent/leaf";

type Answer<T> = LocalBoxFuture<'static, Reading<T>>;
type Hook<T> = Rc<dyn Fn(&str) -> Answer<T>>;

fn hook<T: 'static>(answer: impl Fn(&str) -> Reading<T> + 'static) -> Hook<T> {
    Rc::new(move |path| {
        let result = answer(path);
        async move { result }.boxed_local()
    })
}

fn native<T>(code: NativeIoCode) -> Reading<T> {
    Err(NativeIoError::new(code).into())
}

struct FakeSources {
    platform: Cell<&'static str>,
    values: Rc<RefCell<HashMap<String, String>>>,
    read: RefCell<Hook<String>>,
    reads: Cell<usize>,
    page_size: Cell<Reading<i64>>,
    cgroup: RefCell<Hook<CgroupReading>>,
    storage: RefCell<Hook<StorageReading>>,
}

#[async_trait(?Send)]
impl ReadText for FakeSources {
    async fn read(&self, path: &str) -> Reading<String> {
        self.reads.set(self.reads.get() + 1);
        let answer = (self.read.borrow())(path);
        answer.await
    }
}

#[async_trait(?Send)]
impl HostResourceSources for FakeSources {
    fn platform(&self) -> &str {
        self.platform.get()
    }
    async fn page_size(&self) -> Reading<i64> {
        self.page_size.get()
    }
    async fn cgroup(&self) -> Reading<CgroupReading> {
        let answer = (self.cgroup.borrow())("");
        answer.await
    }
    async fn storage(&self, path: &str) -> Reading<StorageReading> {
        let answer = (self.storage.borrow())(path);
        answer.await
    }
}

#[derive(Default)]
struct FakeClocks {
    mono: Cell<f64>,
    wall: Cell<f64>,
}

impl FakeClocks {
    fn advance(&self, ms: f64) {
        self.mono.set(self.mono.get() + ms);
        self.jump_wall(ms);
    }
    fn jump_wall(&self, ms: f64) {
        self.wall.set(self.wall.get() + ms);
    }
}

impl CollectorClock for FakeClocks {
    fn monotonic(&self) -> f64 {
        self.mono.get()
    }
    fn wall(&self) -> f64 {
        self.wall.get()
    }
}

struct Harness {
    collector: HostResourceCollector,
    sources: Rc<FakeSources>,
    clock: Rc<FakeClocks>,
}

fn disk(path: &str) -> StorageReading {
    let temp = path == "/secret/temp";
    StorageReading {
        total_bytes: 10_000,
        available_bytes: 5_000,
        device: if temp { "88" } else { "77" }.to_owned(),
        backing: if temp {
            StorageBacking::Tmpfs
        } else {
            StorageBacking::Disk
        },
    }
}

fn harness() -> Harness {
    let clock = Rc::new(FakeClocks::default());
    clock.jump_wall(orrery_js::date::parse("2026-10-04T12:00:00.000Z").unwrap() as f64);
    let values = [
        ("/proc/sys/kernel/random/boot_id", BOOT),
        (
            "/proc/stat",
            "cpu  100 0 0 100 0 0 0 0 90 0\ncpu0 100 0 0 100 0 0 0 0 90 0\n",
        ),
        (
            "/proc/meminfo",
            "MemTotal: 10000 kB\nMemAvailable: 5000 kB\nMemFree: 1000 kB\nSwapTotal: 10000 kB\nSwapFree: 1000 kB\n",
        ),
        ("/proc/vmstat", "pswpin 10\npswpout 20\n"),
    ];
    let values = values.map(|(path, text)| (path.to_owned(), text.to_owned()));
    let values = Rc::new(RefCell::new(HashMap::from(values)));
    let files = values.clone();
    let cgroup = CgroupReading {
        cpu: Ok(ResourceCpuLimit {
            effective_cores: 1.0,
            quota_cores: Some(1.0),
            cpuset_cores: 4,
            scope: CgroupScope::VisibleCgroupHierarchy,
        }),
        memory: Ok(ResourceMemoryLimit {
            limit_bytes: Some(10_000),
            current_bytes: 1_000,
            headroom_bytes: Some(9_000),
            scope: CgroupScope::VisibleCgroupHierarchy,
        }),
    };
    let sources = Rc::new(FakeSources {
        platform: Cell::new("linux"),
        read: RefCell::new(hook(move |path| Ok(files.borrow()[path].clone()))),
        values,
        reads: Cell::new(0),
        page_size: Cell::new(Ok(4096)),
        cgroup: RefCell::new(hook(move |_| Ok(cgroup.clone()))),
        storage: RefCell::new(hook(|path| Ok(disk(path)))),
    });
    let paths = [
        (StorageRole::Store, "/secret/store"),
        (StorageRole::Workspace, "/secret/work"),
        (StorageRole::Temp, "/secret/temp"),
    ];
    let collector = HostResourceCollector::new(HostResourceCollectorOptions {
        daemon_instance_id: DAEMON.to_owned(),
        storage_paths: paths.map(|(role, path)| (role, path.to_owned())).into(),
        sources: sources.clone(),
        clock: clock.clone(),
        host_id: orrery_sys::crypto::random_uuid(),
    });
    Harness {
        collector: collector.unwrap(),
        sources,
        clock,
    }
}

impl Harness {
    async fn snapshot(&self) -> HostResourceSnapshot {
        self.collector.snapshot().await.unwrap()
    }
    fn set(&self, path: &str, text: &str) {
        self.sources
            .values
            .borrow_mut()
            .insert(path.to_owned(), text.to_owned());
    }
    /// Answers one path in another way, and the others as before.
    fn read_as(&self, path: &'static str, answer: impl Fn(Answer<String>) -> Answer<String> + 'static) {
        let before = self.sources.read.borrow().clone();
        *self.sources.read.borrow_mut() = Rc::new(move |read| match read == path {
            true => answer(before(read)),
            false => before(read),
        });
    }
}

/// `expect(actual).toMatchObject(expected)`
fn matches(actual: impl serde::Serialize, expected: Value) {
    fn within(actual: &Value, expected: &Value) -> bool {
        match (actual, expected) {
            (Value::Object(actual), Value::Object(expected)) => expected
                .iter()
                .all(|(key, value)| actual.get(key).is_some_and(|actual| within(actual, value))),
            (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
            _ => actual == expected,
        }
    }
    let actual = serde_json::to_value(actual).unwrap();
    assert!(within(&actual, &expected), "{actual:#} does not match {expected:#}");
}

fn codes(snapshot: &HostResourceSnapshot) -> Vec<ResourceWarningCode> {
    snapshot.warnings.iter().map(|warning| warning.code).collect()
}

fn memory_limit_pressure(snapshot: &HostResourceSnapshot) -> bool {
    snapshot.warnings.iter().any(|warning| {
        warning.code == ResourceWarningCode::MemoryPressure && warning.metric == ResourceWarningMetric::MemoryLimit
    })
}

#[test]
fn warms_intervals_caches_for_five_seconds_and_measures_cpu_without_guest_double_count() {
    local(async {
        let h = harness();
        let first = h.snapshot().await;
        matches(&first.cpu, json!({"status": "unavailable", "reason": "warming-up"}));
        h.clock.advance(4999.0);
        let cached = h.snapshot().await;
        assert_eq!(cached.storage.len(), 3);
        assert_eq!(cached.age_ms, 4999.0);
        assert_eq!(h.sources.reads.get(), 4);
        h.clock.advance(1.0);
        h.set(
            "/proc/stat",
            "cpu 200 0 0 150 50 0 0 0 190 0\ncpu0 200 0 0 150 50 0 0 0 190 0",
        );
        let second = h.snapshot().await;
        matches(
            &second.cpu,
            json!({
                "status": "available",
                "value": {"utilizationRatio": 0.5, "intervalMs": 5000, "logicalCores": 1},
            }),
        );
        matches(
            &second.swap_activity,
            json!({"status": "available", "value": {"inBytesPerSecond": 0, "outBytesPerSecond": 0}}),
        );
        assert!(!codes(&second).contains(&ResourceWarningCode::SwapActivity));
        second.check().unwrap();
    });
}

#[test]
fn emits_pressure_using_available_memory_and_swap_movement_with_tmpfs_and_device_grouping() {
    local(async {
        let h = harness();
        h.snapshot().await;
        h.clock.advance(5000.0);
        h.set(
            "/proc/stat",
            "cpu 200 0 0 100 0 0 0 0 190 0\ncpu0 200 0 0 100 0 0 0 0 190 0",
        );
        h.set(
            "/proc/meminfo",
            "MemTotal: 10000 kB\nMemAvailable: 100 kB\nMemFree: 200 kB\nSwapTotal: 10000 kB\nSwapFree: 1000 kB",
        );
        h.set("/proc/vmstat", "pswpin 10000\npswpout 20000");
        let s = h.snapshot().await;
        let pressure = [
            ResourceWarningCode::CpuPressure,
            ResourceWarningCode::MemoryPressure,
            ResourceWarningCode::SwapActivity,
        ];
        assert!(pressure.iter().all(|code| codes(&s).contains(code)));
        let backings: Vec<_> = s
            .storage
            .iter()
            .map(|disk| disk.measurement.available().map(|value| value.backing_id))
            .collect();
        assert_eq!(
            backings,
            [Some(BackingId::Fs1), Some(BackingId::Fs1), Some(BackingId::Fs2)]
        );
        matches(
            &s.storage[2].measurement,
            json!({"value": {"backing": "tmpfs", "capacityRelation": "shared-memory"}}),
        );
        let text = orrery_js::json::stringify(&s);
        for forbidden in ["/secret", "device", "argv", "environment", "credential"] {
            assert!(!text.contains(forbidden), "{forbidden}");
        }
    });
}

#[test]
fn retains_stale_observations_on_partial_refresh_and_expires_cached_data_by_monotonic_age() {
    local(async {
        let h = harness();
        h.snapshot().await;
        h.clock.advance(5000.0);
        h.read_as("/proc/meminfo", |_| {
            async { native(NativeIoCode::Eacces) }.boxed_local()
        });
        let s = h.snapshot().await;
        matches(
            &s.memory,
            json!({"status": "stale", "ageMs": 5000, "reason": "permission-denied"}),
        );
        h.clock.advance(15000.0);
        matches(
            h.collector.peek().unwrap().memory,
            json!({"status": "stale", "ageMs": 20000, "reason": "expired"}),
        );
    });
}

#[test]
fn resets_baselines_on_boot_change_counter_decrease_and_clock_discontinuity() {
    local(async {
        let h = harness();
        h.snapshot().await;
        h.clock.advance(5000.0);
        h.set("/proc/stat", "cpu 1 0 0 1 0 0 0 0\ncpu0 1 0 0 1 0 0 0 0");
        matches(h.snapshot().await.cpu, json!({"reason": "counter-reset"}));
        h.clock.advance(5000.0);
        h.set("/proc/sys/kernel/random/boot_id", DAEMON);
        matches(h.snapshot().await.cpu, json!({"reason": "counter-reset"}));
        h.clock.advance(5000.0);
        h.clock.jump_wall(-60000.0);
        matches(h.snapshot().await.cpu, json!({"reason": "clock-discontinuity"}));
        h.clock.advance(-10000.0);
        assert!(h.collector.peek().is_none());
        matches(h.snapshot().await.cpu, json!({"reason": "clock-discontinuity"}));
    });
}

#[test]
fn fails_closed_on_small_backwards_clock_jumps_without_bypassing_the_refresh_cooldown() {
    local(async {
        let h = harness();
        h.snapshot().await;
        h.clock.advance(1000.0);
        h.clock.jump_wall(-2000.0);
        matches(h.snapshot().await.memory, json!({"reason": "clock-discontinuity"}));
        assert_eq!(h.sources.reads.get(), 4);
        h.clock.advance(4000.0);
        matches(h.snapshot().await.cpu, json!({"reason": "clock-discontinuity"}));
        assert_eq!(h.sources.reads.get(), 8);
    });
}

#[test]
fn handles_a_clock_rewind_while_io_is_pending_before_validating_the_final_snapshot() {
    local(async {
        let h = harness();
        let clock = h.clock.clone();
        *h.sources.storage.borrow_mut() = hook(move |path| {
            clock.jump_wall(-1000.0);
            Ok(disk(path))
        });
        let s = h.snapshot().await;
        matches(&s.memory, json!({"reason": "clock-discontinuity"}));
        s.check().unwrap();
    });
}

#[test]
fn marks_a_delayed_collection_stale_rather_than_rejecting_valid_old_values() {
    local(async {
        let h = harness();
        let clock = h.clock.clone();
        h.read_as("/proc/sys/kernel/random/boot_id", move |read| {
            clock.advance(20_000.0);
            read
        });
        let s = h.snapshot().await;
        assert!(s.memory.is_stale());
        s.check().unwrap();
    });
}

#[test]
fn coalesces_simultaneous_refreshes_and_retains_four_stuck_slots_after_timeout() {
    local_paused(async {
        let h = harness();
        *h.sources.read.borrow_mut() = Rc::new(|_| std::future::pending().boxed_local());
        let (first, same) = tokio::join!(h.snapshot(), h.snapshot());
        assert_eq!(same.sequence, first.sequence);
        matches(&first.cpu, json!({"reason": "timeout"}));
        matches(&first.memory_limit, json!({"reason": "busy"}));
        assert_eq!(h.sources.reads.get(), 4);
        h.clock.advance(5000.0);
        matches(h.snapshot().await.cpu, json!({"reason": "busy"}));
        assert_eq!(h.sources.reads.get(), 4);
    });
}

#[test]
fn releases_timed_out_slots_only_when_the_actual_read_settles() {
    local_paused(async {
        let h = harness();
        let original = h.sources.read.borrow().clone();
        let (stat, release) = Promise::with_resolver();
        h.read_as("/proc/stat", move |_| stat.clone().boxed_local());
        let snapshot = h.snapshot().await;
        matches(&snapshot.cpu, json!({"reason": "timeout"}));
        assert_eq!(h.collector.0.active.get(), 1);
        release.resolve(Ok(h.sources.values.borrow()["/proc/stat"].clone()));
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert_eq!(h.collector.0.active.get(), 0);
        *h.sources.read.borrow_mut() = original;
        h.clock.advance(5000.0);
        assert!(h.snapshot().await.memory.is_available());
    });
}

#[test]
fn rejects_oversized_and_malformed_sources_with_fixed_reasons_and_keeps_capability_support_stable() {
    local(async {
        let h = harness();
        h.set(
            "/proc/stat",
            &"x".repeat(HOST_RESOURCE_LIMITS.source_bytes as usize + 1),
        );
        *h.sources.storage.borrow_mut() = hook(|_| {
            Ok(StorageReading {
                total_bytes: -1,
                available_bytes: 0,
                device: "private".to_owned(),
                backing: StorageBacking::Unknown,
            })
        });
        let s = h.snapshot().await;
        matches(&s.cpu, json!({"status": "unavailable", "reason": "invalid-source"}));
        matches(&s.storage[0].measurement, json!({"reason": "invalid-source"}));
        assert!(s.capabilities.contains(&ResourceCapability::Cpu));
    });
}

#[test]
fn keeps_ram_available_when_swap_fields_are_missing_and_swap_when_mem_available_is_absent() {
    local(async {
        let h = harness();
        h.set("/proc/meminfo", "MemTotal: 10 kB\nMemAvailable: 5 kB\nMemFree: 1 kB");
        let s = h.snapshot().await;
        assert!(s.memory.is_available());
        matches(&s.swap, json!({"reason": "invalid-source"}));
        let other = harness();
        other.set(
            "/proc/meminfo",
            "MemTotal: 10 kB\nMemFree: 1 kB\nSwapTotal: 10 kB\nSwapFree: 2 kB",
        );
        let partial = other.snapshot().await;
        matches(&partial.memory, json!({"reason": "invalid-source"}));
        assert!(partial.swap.is_available());
    });
}

#[test]
fn isolates_contradictory_backing_types_on_one_device_without_losing_other_metrics() {
    local(async {
        let h = harness();
        *h.sources.storage.borrow_mut() = hook(|path| {
            Ok(StorageReading {
                device: "same-device".to_owned(),
                ..disk(path)
            })
        });
        let s = h.snapshot().await;
        for disk in &s.storage {
            matches(
                &disk.measurement,
                json!({"status": "unavailable", "reason": "invalid-source"}),
            );
        }
        assert!(s.memory.is_available());
        s.check().unwrap();
    });
}

#[test]
fn does_not_mix_old_filesystem_identities_into_a_refreshed_storage_map() {
    local(async {
        let h = harness();
        h.snapshot().await;
        h.clock.advance(5000.0);
        *h.sources.storage.borrow_mut() = hook(|path| match path {
            "/secret/store" => Err(SourceFailure::Other),
            path => Ok(disk(path)),
        });
        let s = h.snapshot().await;
        matches(&s.storage[0].measurement, json!({"status": "unavailable"}));
        matches(
            &s.storage[1].measurement,
            json!({"status": "available", "value": {"backingId": "fs-1"}}),
        );
    });
}

#[test]
fn does_not_assume_a_page_size_and_returns_explicit_unsupported_platform_states() {
    local(async {
        let h = harness();
        h.sources.page_size.set(Err(SourceFailure::Other));
        h.snapshot().await;
        h.clock.advance(5000.0);
        matches(
            h.snapshot().await.swap_activity,
            json!({"status": "unavailable", "reason": "source-failed"}),
        );
        let other = harness();
        other.sources.platform.set("darwin");
        let s = other.snapshot().await;
        matches(
            &s.cpu,
            json!({"status": "unsupported", "reason": "unsupported-platform"}),
        );
        assert_eq!(other.sources.reads.get(), 0);
        assert_eq!(s.capabilities, [ResourceCapability::Storage]);
    });
}

// ------------------------------------------------ bounded visible cgroup hierarchy

/// Files by path, one of which may fail, and the paths that were read.
#[derive(Clone, Default)]
struct Files {
    values: HashMap<String, String>,
    fail: Option<(String, NativeIoCode)>,
    paths: Rc<RefCell<Vec<String>>>,
}

#[async_trait(?Send)]
impl ReadText for Files {
    async fn read(&self, path: &str) -> Reading<String> {
        self.paths.borrow_mut().push(path.to_owned());
        if let Some((failing, code)) = &self.fail
            && failing == path
        {
            return native(*code);
        }
        match self.values.get(path) {
            Some(text) => Ok(text.clone()),
            None => native(NativeIoCode::Enoent),
        }
    }
}

fn files() -> Files {
    let values = [
        ("/proc/self/cgroup", "0::/parent/leaf\n"),
        (
            "/proc/self/mountinfo",
            "1 0 0:1 / /sys/fs/cgroup rw - cgroup2 cgroup rw",
        ),
        ("/sys/fs/cgroup/cpuset.cpus.effective", "0-7"),
        ("/sys/fs/cgroup/parent/cpuset.cpus.effective", "0-3"),
        ("/sys/fs/cgroup/parent/cpu.max", "150000 100000"),
        ("/sys/fs/cgroup/parent/memory.max", "10000"),
        ("/sys/fs/cgroup/parent/memory.current", "9500"),
        ("/sys/fs/cgroup/parent/leaf/cpuset.cpus.effective", "0-1"),
        ("/sys/fs/cgroup/parent/leaf/cpu.max", "max 100000"),
        ("/sys/fs/cgroup/parent/leaf/memory.max", "8000"),
        ("/sys/fs/cgroup/parent/leaf/memory.current", "1000"),
    ];
    Files::default().with(&values)
}

impl Files {
    fn with(mut self, values: &[(&str, &str)]) -> Self {
        let values = values
            .iter()
            .map(|(path, text)| ((*path).to_owned(), (*text).to_owned()));
        self.values.extend(values);
        self
    }
    fn failing(mut self, path: &str, code: NativeIoCode) -> Self {
        self.fail = Some((path.to_owned(), code));
        self
    }
    fn mount(self, h: &Harness) {
        *h.sources.cgroup.borrow_mut() = Rc::new(move |_| {
            let files = self.clone();
            async move { read_cgroup(&files).await }.boxed_local()
        });
    }
}

fn refused(code: NativeIoCode) -> Value {
    let (status, reason) = match code {
        NativeIoCode::Enoent => ("unsupported", "unsupported-source"),
        _ => ("permission-denied", "permission-denied"),
    };
    json!({"status": status, "source": "linux-cgroup-v2", "reason": reason})
}

#[test]
fn preserves_memory_pressure_when_a_cpu_control_fails() {
    local(async {
        for file in ["cpu.max", "cpuset.cpus.effective"] {
            for code in [NativeIoCode::Enoent, NativeIoCode::Eacces] {
                let h = harness();
                files()
                    .with(&[("/sys/fs/cgroup/parent/leaf/memory.max", "10000")])
                    .failing(&format!("/sys/fs/cgroup/parent/{file}"), code)
                    .mount(&h);
                let s = h.snapshot().await;
                assert_eq!(serde_json::to_value(&s.cpu_limit).unwrap(), refused(code), "{file}");
                matches(
                    &s.memory_limit,
                    json!({
                        "status": "available",
                        "value": {"limitBytes": 10000, "currentBytes": 1000, "headroomBytes": 500},
                    }),
                );
                assert!(memory_limit_pressure(&s));
                assert!(codes(&s).contains(&ResourceWarningCode::PartialData));
                s.check().unwrap();
            }
        }
    });
}

#[test]
fn preserves_cpu_limits_when_a_memory_control_fails() {
    local(async {
        for file in ["memory.max", "memory.current"] {
            for code in [NativeIoCode::Enoent, NativeIoCode::Eacces] {
                let h = harness();
                files().failing(&format!("{LEAF}/{file}"), code).mount(&h);
                let s = h.snapshot().await;
                matches(
                    &s.cpu_limit,
                    json!({
                        "status": "available",
                        "value": {"effectiveCores": 1.5, "quotaCores": 1.5, "cpusetCores": 2},
                    }),
                );
                assert_eq!(serde_json::to_value(&s.memory_limit).unwrap(), refused(code), "{file}");
                assert!(!codes(&s).contains(&ResourceWarningCode::MemoryPressure));
                s.check().unwrap();
            }
        }
    });
}

#[test]
fn retains_only_the_failed_metric_as_stale_while_refreshing_independent_memory_pressure() {
    local(async {
        let h = harness();
        files().mount(&h);
        h.snapshot().await;
        h.clock.advance(5000.0);
        files()
            .with(&[("/sys/fs/cgroup/parent/memory.current", "9800")])
            .failing(&format!("{LEAF}/cpu.max"), NativeIoCode::Eacces)
            .mount(&h);
        let s = h.snapshot().await;
        matches(
            &s.cpu_limit,
            json!({"status": "stale", "reason": "permission-denied", "ageMs": 5000}),
        );
        matches(
            &s.memory_limit,
            json!({"status": "available", "ageMs": 0, "value": {"headroomBytes": 200}}),
        );
        assert!(memory_limit_pressure(&s));
    });
}

#[test]
fn fails_both_metrics_closed_when_discovery_is_denied() {
    local(async {
        for path in ["/proc/self/cgroup", "/proc/self/mountinfo"] {
            let h = harness();
            let files = files().failing(path, NativeIoCode::Eacces);
            let paths = files.paths.clone();
            files.mount(&h);
            let s = h.snapshot().await;
            let denied = refused(NativeIoCode::Eacces);
            assert_eq!(serde_json::to_value(&s.cpu_limit).unwrap(), denied);
            assert_eq!(serde_json::to_value(&s.memory_limit).unwrap(), denied);
            assert!(paths.borrow().iter().all(|file| file.starts_with("/proc/self/")));
        }
    });
}

#[test]
fn accepts_independently_absent_root_cpu_controls_without_losing_namespace_root_memory_limits() {
    local(async {
        let files = files().with(&[
            ("/sys/fs/cgroup/memory.max", "10000"),
            ("/sys/fs/cgroup/memory.current", "9900"),
        ]);
        let result = read_cgroup(&files).await.unwrap();
        assert_eq!(result.cpu.unwrap().effective_cores, 1.5);
        assert_eq!(result.memory.unwrap().headroom_bytes, Some(100));
    });
}

#[test]
fn refuses_incomplete_root_memory_controls_without_suppressing_readable_cpu_limits() {
    local(async {
        let files = files().with(&[
            ("/sys/fs/cgroup/cpu.max", "50000 100000"),
            ("/sys/fs/cgroup/memory.max", "10000"),
        ]);
        let result = read_cgroup(&files).await.unwrap();
        assert_eq!(result.cpu.unwrap().effective_cores, 0.5);
        assert_eq!(result.memory, Err(ResourceReason::ScopeUnverified));
    });
}

#[test]
fn uses_ancestor_quota_and_sibling_consumption_without_treating_the_leaf_as_the_machine() {
    local(async {
        let files = files();
        let result = read_cgroup(&files).await.unwrap();
        let cpu = result.cpu.unwrap();
        assert_eq!(
            (cpu.effective_cores, cpu.quota_cores, cpu.cpuset_cores),
            (1.5, Some(1.5), 2)
        );
        let memory = result.memory.unwrap();
        let limits = (memory.limit_bytes, memory.current_bytes, memory.headroom_bytes);
        assert_eq!(limits, (Some(8000), 1000, Some(500)));
        assert_eq!(files.paths.borrow().len(), 14);
    });
}

#[test]
fn includes_limits_exposed_at_a_namespace_root() {
    local(async {
        let files = files().with(&[
            ("/sys/fs/cgroup/cpu.max", "50000 100000"),
            ("/sys/fs/cgroup/memory.max", "10000"),
            ("/sys/fs/cgroup/memory.current", "9900"),
        ]);
        let result = read_cgroup(&files).await.unwrap();
        assert_eq!(result.cpu.unwrap().effective_cores, 0.5);
        assert_eq!(result.memory.unwrap().headroom_bytes, Some(100));
    });
}

#[test]
fn fails_closed_on_hidden_escaped_too_deep_or_v1_membership() {
    local(async {
        for (membership, reason) in [
            ("0::/", SourceError::ScopeUnverified),
            ("0::/../secret", SourceError::ScopeUnverified),
            ("0::/a/b/c/d/e/f/g/h/i", SourceError::ScopeUnverified),
            ("0::/a\\b", SourceError::ScopeUnverified),
            ("2:memory:/parent/leaf", SourceError::UnsupportedSource),
            ("0::/a\n1:cpu:/a", SourceError::UnsupportedSource),
        ] {
            let files = files().with(&[("/proc/self/cgroup", membership)]);
            assert_eq!(read_cgroup(&files).await, Err(reason.into()), "{membership}");
        }
    });
}

#[test]
fn marks_subtree_mounts_unverified_instead_of_claiming_unlimited_resources() {
    local(async {
        let hidden = "1 0 0:1 /hidden /sys/fs/cgroup rw - cgroup2 cgroup rw";
        let files = files().with(&[("/proc/self/mountinfo", hidden)]);
        let refused = Err(SourceError::ScopeUnverified.into());
        assert_eq!(read_cgroup(&files).await, refused);
    });
}

#[test]
fn a_collector_needs_two_uuids() {
    let h = harness();
    let named = |daemon: &str, host: &str| {
        HostResourceCollector::new(HostResourceCollectorOptions {
            daemon_instance_id: daemon.to_owned(),
            storage_paths: HashMap::new(),
            sources: h.sources.clone(),
            clock: h.clock.clone(),
            host_id: host.to_owned(),
        })
    };
    assert!(named(DAEMON, BOOT).is_ok());
    for refused in [named("daemon", BOOT), named(DAEMON, "host")] {
        assert_eq!(refused.err().unwrap().message(), "invalid collector identity");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn reads_this_linux_machine_through_the_worker() {
    local(async {
        let temp = std::env::temp_dir();
        let resources = daemon_host_resource_source(DAEMON, &temp, &temp, &temp).unwrap();
        let text = resources.snapshot(&AbortSignal::never()).await.unwrap();
        resources.close();
        let snapshot = HostResourceSnapshot::parse(&orrery_js::json::parse(&text).unwrap()).unwrap();
        assert!(snapshot.memory.is_available());
        assert!(snapshot.storage.iter().all(|disk| disk.measurement.is_available()));
        // The first CPU sample has no interval yet: never a fabricated zero.
        assert!(!snapshot.cpu.is_available());
        assert!(!text.contains(&*temp.to_string_lossy()));
    });
}
