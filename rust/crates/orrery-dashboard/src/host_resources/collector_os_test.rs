//! The collector's half of packages/daemon/test/host-resources-os-1819.test.ts: CPU and memory on Windows
//! and macOS, as the collector publishes them. What a system call's answer means is in node_os.rs.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::*;
use orrery_protocol::host_resources::ResourceMemory;

const GIB: i64 = 1 << 30;

fn counters(total: i64, idle: i64, logical_cores: i64) -> CpuCounters {
    CpuCounters {
        total,
        idle,
        logical_cores,
    }
}

fn memory(available_bytes: i64) -> ResourceMemory {
    ResourceMemory {
        total_bytes: 16 * GIB,
        available_bytes,
        free_bytes: None,
    }
}

/// What the system's calls answer, and how often they were made.
struct FakeOs {
    cpu: Cell<Reading<CpuCounters>>,
    memory: RefCell<Reading<ResourceMemory>>,
    calls: Cell<usize>,
}

#[async_trait(?Send)]
impl OsSources for FakeOs {
    async fn cpu(&self) -> Reading<CpuCounters> {
        self.calls.set(self.calls.get() + 1);
        self.cpu.get()
    }
    async fn memory(&self) -> Reading<ResourceMemory> {
        self.calls.set(self.calls.get() + 1);
        self.memory.borrow().clone()
    }
}

struct FakeSources {
    platform: &'static str,
    os: Rc<FakeOs>,
    /// The Linux sources that were read.
    linux: Rc<Cell<usize>>,
}

impl FakeSources {
    fn unread<T>(&self) -> Reading<T> {
        self.linux.set(self.linux.get() + 1);
        Err(SourceFailure::Other)
    }
}

#[async_trait(?Send)]
impl ReadText for FakeSources {
    async fn read(&self, _: &str) -> Reading<String> {
        self.unread()
    }
}

#[async_trait(?Send)]
impl HostResourceSources for FakeSources {
    fn platform(&self) -> &str {
        self.platform
    }
    async fn page_size(&self) -> Reading<i64> {
        self.unread()
    }
    async fn cgroup(&self) -> Reading<CgroupReading> {
        self.unread()
    }
    async fn storage(&self, _: &str) -> Reading<StorageReading> {
        Ok(StorageReading {
            total_bytes: 100,
            available_bytes: 50,
            device: "1".to_owned(),
            backing: StorageBacking::Unknown,
        })
    }
    fn os(&self) -> Option<Rc<dyn OsSources>> {
        Some(self.os.clone())
    }
}

#[derive(Default)]
struct FakeClocks {
    mono: Cell<f64>,
    wall: Cell<f64>,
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
    clock: Rc<FakeClocks>,
    os: Rc<FakeOs>,
    linux: Rc<Cell<usize>>,
}

fn harness(platform: &'static str) -> Harness {
    let clock = Rc::new(FakeClocks::default());
    clock
        .wall
        .set(orrery_js::date::parse("2026-12-25T06:00:00.000Z").unwrap() as f64);
    let os = Rc::new(FakeOs {
        cpu: Cell::new(Ok(counters(1000, 500, 8))),
        memory: RefCell::new(Ok(memory(8 * GIB))),
        calls: Cell::default(),
    });
    let linux = Rc::<Cell<usize>>::default();
    let paths = [
        (StorageRole::Store, "s"),
        (StorageRole::Workspace, "w"),
        (StorageRole::Temp, "t"),
    ];
    let collector = HostResourceCollector::new(HostResourceCollectorOptions {
        daemon_instance_id: "10000000-0000-4000-8000-000000000001".to_owned(),
        storage_paths: paths.map(|(role, path)| (role, path.to_owned())).into(),
        sources: Rc::new(FakeSources {
            platform,
            os: os.clone(),
            linux: linux.clone(),
        }),
        clock: clock.clone(),
        host_id: orrery_sys::crypto::random_uuid(),
    });
    Harness {
        collector: collector.unwrap(),
        clock,
        os,
        linux,
    }
}

impl Harness {
    async fn snapshot(&self) -> HostResourceSnapshot {
        self.collector.snapshot().await.unwrap()
    }
    fn advance(&self, ms: f64, wall_ms: f64) {
        self.clock.mono.set(self.clock.mono.get() + ms);
        self.clock.wall.set(self.clock.wall.get() + wall_ms);
    }
    fn cpu(&self, total: i64, idle: i64, cores: i64) {
        self.os.cpu.set(Ok(counters(total, idle, cores)));
    }
    /// The next snapshot, five seconds on, with these counters.
    async fn next(&self, total: i64, idle: i64, cores: i64) -> HostResourceSnapshot {
        self.advance(5000.0, 5000.0);
        self.cpu(total, idle, cores);
        self.snapshot().await
    }
}

fn value(metric: &impl serde::Serialize) -> Value {
    serde_json::to_value(metric).unwrap()
}

fn unavailable(reason: &str) -> Value {
    json!({"status": "unavailable", "source": "node-os-cpus", "reason": reason})
}

fn codes(snapshot: &HostResourceSnapshot) -> Value {
    snapshot.warnings.iter().map(|warning| value(&warning.code)).collect()
}

#[test]
fn measures_cpu_over_an_interval_and_memory_at_once() {
    local(async {
        for platform in ["win32", "darwin"] {
            let h = harness(platform);
            let first = h.snapshot().await;
            first.check().unwrap();
            assert_eq!(value(&first.capabilities), json!(["cpu", "memory", "storage"]));
            assert_eq!(value(&first.cpu), unavailable("warming-up"));
            assert_eq!(
                value(&first.memory),
                json!({
                    "status": "available",
                    "source": "node-os-memory",
                    "precision": "estimate",
                    "observedAt": "2026-12-25T06:00:00.000Z",
                    "ageMs": 0.0,
                    "value": {"totalBytes": 16 * GIB, "availableBytes": 8 * GIB, "freeBytes": null},
                })
            );
            let second = h.next(2000, 750, 8).await;
            assert_eq!(second.cpu.source(), ResourceSource::NodeOsCpus);
            let cpu = second.cpu.available().unwrap();
            assert_eq!(
                (cpu.utilization_ratio, cpu.interval_ms, cpu.logical_cores),
                (0.75, 5000.0, 8)
            );
            // What these platforms do not measure stays unsupported, and nothing under /proc is read.
            for metric in [
                value(&second.boot_id),
                value(&second.swap),
                value(&second.swap_activity),
                value(&second.cpu_limit),
                value(&second.memory_limit),
            ] {
                assert_eq!(metric["status"], "unsupported");
                assert_eq!(metric["reason"], "unsupported-platform");
            }
            assert_eq!(h.linux.get(), 0);
        }
    });
}

#[test]
fn warns_of_cpu_and_memory_pressure_as_on_linux() {
    local(async {
        let h = harness("win32");
        h.snapshot().await;
        *h.os.memory.borrow_mut() = Ok(memory(GIB));
        let snapshot = h.next(2000, 510, 8).await;
        assert_eq!(
            codes(&snapshot),
            json!(["cpu-pressure", "memory-pressure", "partial-data"])
        );
    });
}

#[test]
fn starts_a_new_interval_after_counters_go_backwards_the_core_count_changes_or_the_clock_jumps() {
    local(async {
        let h = harness("win32");
        h.snapshot().await;
        assert_eq!(value(&h.next(100, 50, 8).await.cpu), unavailable("counter-reset"));
        assert_eq!(value(&h.next(200, 100, 4).await.cpu), unavailable("counter-reset"));
        h.advance(5000.0, 60_000.0);
        h.cpu(300, 150, 4);
        assert_eq!(value(&h.snapshot().await.cpu), unavailable("clock-discontinuity"));
        // The interval that started then is measured by the next snapshot.
        let next = h.next(400, 225, 4).await;
        assert_eq!(next.cpu.available().map(|cpu| cpu.utilization_ratio), Some(0.25));
    });
}

#[test]
fn keeps_the_last_reading_as_stale_when_a_later_one_fails_and_fails_each_on_its_own() {
    local(async {
        let h = harness("win32");
        h.snapshot().await;
        *h.os.memory.borrow_mut() = Err(SourceError::SourceFailed.into());
        let snapshot = h.next(2000, 1000, 8).await;
        assert!(snapshot.cpu.is_available());
        let memory = value(&snapshot.memory);
        assert_eq!(memory["status"], "stale");
        assert_eq!(memory["reason"], "source-failed");
        assert_eq!(memory["ageMs"], 5000.0);
    });
}

#[test]
fn does_not_read_these_sources_on_linux_or_on_a_platform_nobody_checked() {
    local(async {
        let h = harness("freebsd");
        let snapshot = h.snapshot().await;
        assert_eq!(snapshot.capabilities, [ResourceCapability::Storage]);
        assert_eq!(
            value(&snapshot.cpu),
            json!({"status": "unsupported", "source": "linux-proc-stat", "reason": "unsupported-platform"})
        );
        let linux = harness("linux");
        linux.snapshot().await;
        assert!(linux.linux.get() > 0);
        assert_eq!((h.os.calls.get(), linux.os.calls.get()), (0, 0));
    });
}

/// The end of packages/daemon/test/host-resources-mount.test.ts, which runs on these two systems alone.
#[cfg(any(windows, target_vendor = "apple"))]
#[test]
fn reads_this_machines_cpu_and_memory_through_the_worker() {
    local(async {
        let temp = std::env::temp_dir();
        let paths = STORAGE_ROLES.map(|role| (role, temp.to_string_lossy().into_owned()));
        let options = HostResourceCollectorOptions::new("30000000-0000-4000-8000-000000000003", paths.into());
        let collector = HostResourceCollector::new(options.unwrap()).unwrap();
        let first = collector.snapshot().await.unwrap();
        assert_eq!(value(&first.capabilities), json!(["cpu", "memory", "storage"]));
        // The first CPU sample has no interval yet: never a fabricated zero.
        assert_eq!(value(&first.cpu), unavailable("warming-up"));
        // One core kept busy across the interval, so the machine cannot read as idle.
        let until = Instant::now() + Duration::from_millis(5100);
        while Instant::now() < until {}
        let second = collector.snapshot().await.unwrap();
        collector.close();
        let cores = orrery_sys::os::cpu_times().len() as i64;
        let cpu = second.cpu.available().expect("a CPU reading");
        assert_eq!(cpu.logical_cores, cores);
        assert!(cpu.utilization_ratio > 0.5 / cores as f64, "{cpu:?}");
        let memory = second.memory.available().expect("a memory reading");
        assert_eq!(memory.total_bytes as u64, orrery_sys::os::memory().total);
        assert!(memory.available_bytes > 0);
        // More than the free pages: what macOS can reclaim counts as available.
        let reclaimable = |free| memory.available_bytes > free;
        assert_eq!(memory.free_bytes.map(reclaimable), cfg!(not(windows)).then_some(true));
        assert_eq!(
            value(&second.swap),
            json!({"status": "unsupported", "source": "linux-proc-meminfo", "reason": "unsupported-platform"})
        );
    });
}
