//! One budget per daemon, committed before it is acknowledged, shared, never silently recovered and
//! unqualified: from packages/agents/test/judge-budget-701.test.ts. Here rather than in `tests/`
//! because a restart is a process that has seen no budget yet.

use std::fs;
use std::path::PathBuf;

use orrery_testkit::local;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use super::*;

const DAY1: f64 = 1_795_341_600_000.0; // 2026-11-22T10:00:00Z
const DAY2: f64 = DAY1 + DAY_MS;
const DAY3: f64 = DAY2 + DAY_MS;

fn key() -> String {
    judge_budget_key("https://judge.example/v1/messages", "secret:judge-key")
}

struct Setup {
    state: TempDir,
    anchor: TempDir,
    file: PathBuf,
    anchor_file: PathBuf,
    now: Rc<Cell<f64>>,
}

impl Setup {
    fn new() -> Self {
        let (state, anchor) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        Self {
            file: state.path().join(JUDGE_BUDGET_FILENAME.join("/")),
            anchor_file: anchor.path().join(JUDGE_BUDGET_ANCHOR_FILENAME.join("/")),
            state,
            anchor,
            now: Rc::new(Cell::new(DAY1)),
        }
    }

    /// A budget started on the first day, on the second.
    async fn started_yesterday() -> Self {
        let setup = Self::new();
        assert_eq!(setup.budget().initialize().await, started("2026-11-22"));
        setup.now.set(DAY2);
        setup
    }

    fn dirs(&self) -> DaemonJudgeBudgetDirs {
        DaemonJudgeBudgetDirs {
            state_dir: self.state.path().to_str().unwrap().into(),
            anchor_dir: self.anchor.path().to_str().unwrap().into(),
        }
    }

    fn with(&self, options: DaemonJudgeBudgetOptions) -> FileJudgeBudget {
        let now = Rc::clone(&self.now);
        let options = DaemonJudgeBudgetOptions {
            now: Some(Rc::new(move || now.get())),
            ..options
        };
        daemon_judge_budget(&self.dirs(), options).unwrap()
    }

    fn budget(&self) -> FileJudgeBudget {
        self.with(DaemonJudgeBudgetOptions::default())
    }

    fn on(&self, io: Rc<dyn JudgeBudgetIo>) -> FileJudgeBudget {
        self.with(DaemonJudgeBudgetOptions {
            io: Some(io),
            ..DaemonJudgeBudgetOptions::default()
        })
    }

    async fn reserve(&self, limit: i64) -> bool {
        self.budget().reserve(&key(), limit).await
    }

    /// What a restarted daemon sees: the same files, and no memory of this process.
    fn restarted(&self) -> FileJudgeBudget {
        let file = resolve(&[self.file.to_str().unwrap()]);
        SEEN.lock().unwrap().get_or_insert_default().remove(&file);
        self.budget()
    }

    fn text(&self) -> String {
        fs::read_to_string(&self.file).unwrap()
    }

    fn read(&self) -> Value {
        orrery_js::json::parse(&self.text()).unwrap()
    }

    fn read_anchor(&self) -> Value {
        orrery_js::json::parse(&fs::read_to_string(&self.anchor_file).unwrap()).unwrap()
    }
}

fn started(day: &str) -> JudgeBudgetInitResult {
    JudgeBudgetInitResult::Initialized { day: day.into() }
}

fn not_started(reason: JudgeBudgetInitRefusal) -> JudgeBudgetInitResult {
    JudgeBudgetInitResult::Refused { reason }
}

fn refused(reason: JudgeBudgetRefusal) -> JudgeBudgetState {
    JudgeBudgetState::Refused { reason }
}

fn with(value: &Value, name: &str, field: Value) -> String {
    let mut value = value.clone();
    value.as_object_mut().unwrap().insert(name.into(), field);
    value.to_string()
}

#[test]
fn a_missing_budget_refuses_and_only_initialize_makes_one() {
    local(async {
        let setup = Setup::new();
        setup.now.set(DAY2);
        assert!(!setup.reserve(3).await);
        assert_eq!(setup.budget().initialize().await, started("2026-11-23"));
        assert_eq!(
            setup.budget().initialize().await,
            not_started(JudgeBudgetInitRefusal::Exists)
        );
        // Its first day is spent.
        assert!(!setup.reserve(3).await);
        setup.now.set(DAY3);
        assert!(setup.reserve(3).await);
    });
}

#[test]
fn every_instance_on_the_same_files_shares_it_and_it_survives_a_restart() {
    local(async {
        let setup = Setup::started_yesterday().await;
        let (first, second) = (setup.budget(), setup.budget());
        assert!(first.reserve(&key(), 3).await);
        assert!(second.reserve(&key(), 3).await);
        assert!(setup.restarted().reserve(&key(), 3).await);
        assert!(!first.reserve(&key(), 3).await);
        let read = setup.read();
        assert_eq!((&read["day"], &read["sequence"]), (&json!("2026-11-23"), &json!(3)));
        assert_eq!(read["counts"], json!({ key(): 3 }));
        // Without injected options the daemon gets one object per file.
        let daemon = || daemon_judge_budget(&setup.dirs(), DaemonJudgeBudgetOptions::default()).unwrap();
        assert!(daemon().same_as(&daemon()));
        assert!(!first.same_as(&second));
    });
}

#[test]
fn counts_keys_apart_and_starts_each_day_afresh() {
    local(async {
        let setup = Setup::started_yesterday().await;
        let other = judge_budget_key("https://judge.example/v1/messages", "secret:other");
        assert!(regexp!("^sha256:[0-9a-f]{64}$").test(&key()));
        assert!(setup.reserve(1).await);
        assert!(!setup.reserve(1).await);
        assert!(setup.budget().reserve(&other, 1).await);
        setup.now.set(DAY3);
        assert!(setup.reserve(1).await);
        let read = setup.read();
        assert_eq!(
            (&read["day"], &read["counts"]),
            (&json!("2026-11-24"), &json!({ key(): 1 }))
        );
    });
}

#[test]
fn refuses_when_the_clock_goes_back_or_is_not_a_number() {
    local(async {
        let setup = Setup::started_yesterday().await;
        assert!(setup.reserve(3).await);
        for now in [DAY1, f64::NAN, f64::INFINITY] {
            setup.now.set(now);
            assert!(!setup.reserve(3).await);
        }
        assert_eq!(
            setup.budget().initialize().await,
            not_started(JudgeBudgetInitRefusal::Clock)
        );
    });
}

#[test]
fn a_file_rolled_back_or_replaced_is_refused_until_initialized_again() {
    local(async {
        let setup = Setup::started_yesterday().await;
        let budget = setup.budget();
        let backup = setup.text();
        assert!(budget.reserve(&key(), 3).await);
        assert!(budget.reserve(&key(), 3).await);
        // The earlier copy: fewer calls counted, a lower sequence.
        fs::write(&setup.file, backup).unwrap();
        assert!(!budget.reserve(&key(), 3).await);
        assert!(!budget.reserve(&key(), 3).await);
        // Another budget put in its place, with its own anchor.
        let other = Setup::started_yesterday().await;
        fs::copy(&other.file, &setup.file).unwrap();
        let anchor = fs::read(&setup.anchor_file).unwrap();
        fs::copy(&other.anchor_file, &setup.anchor_file).unwrap();
        assert!(!budget.reserve(&key(), 3).await);
        fs::write(&setup.anchor_file, anchor).unwrap();
        // Only an owner's initialize clears it, and that spends the day.
        fs::remove_file(&setup.file).unwrap();
        assert_eq!(budget.initialize().await, started("2026-11-23"));
        assert!(!budget.reserve(&key(), 3).await);
        setup.now.set(DAY3);
        assert!(budget.reserve(&key(), 3).await);
    });
}

#[test]
fn refuses_a_file_it_cannot_read_parse_or_trust_and_never_repairs_it() {
    local(async {
        let setup = Setup::started_yesterday().await;
        let good = setup.read();
        let mut short = good.clone();
        short.as_object_mut().unwrap().shift_remove("sequence");
        for text in [
            "not json".to_owned(),
            "[]".to_owned(),
            with(&good, "version", json!(1)),
            with(&good, "budgetId", json!("x")),
            with(&good, "sequence", json!(-1)),
            with(&good, "day", json!("23/11/2026")),
            with(&good, "initializedDay", json!("2026-12-01")),
            with(&good, "counts", json!({ key(): 1.5 })),
            with(&good, "counts", json!([])),
            with(&good, "extra", json!(true)),
            short.to_string(),
        ] {
            fs::write(&setup.file, &text).unwrap();
            assert!(!setup.reserve(3).await, "{text}");
            assert_eq!(setup.text(), text);
        }
        fs::remove_file(&setup.file).unwrap();
        fs::create_dir(&setup.file).unwrap();
        assert!(!setup.reserve(3).await);
    });
}

#[test]
fn refuses_an_invalid_key_or_limit() {
    local(async {
        let setup = Setup::started_yesterday().await;
        for (key, limit) in [(String::new(), 3), (key(), 0), (key(), -1), (key(), 1_000_000)] {
            assert!(!setup.budget().reserve(&key, limit).await);
        }
    });
}

#[test]
fn a_backup_restored_before_a_restart_is_refused() {
    local(async {
        let setup = Setup::started_yesterday().await;
        let backup = setup.text();
        assert!(setup.reserve(3).await);
        assert!(setup.reserve(3).await);
        fs::write(&setup.file, &backup).unwrap();
        let after = setup.restarted();
        assert!(!after.reserve(&key(), 3).await);
        assert!(!setup.restarted().reserve(&key(), 3).await);
        // The whole state directory from a backup is no better: the anchor is not in it.
        fs::remove_dir_all(setup.state.path()).unwrap();
        fs::create_dir_all(setup.file.parent().unwrap()).unwrap();
        fs::write(&setup.file, backup).unwrap();
        assert!(!setup.restarted().reserve(&key(), 3).await);

        fs::remove_file(&setup.file).unwrap();
        assert_eq!(after.initialize().await, started("2026-11-23"));
        assert!(!after.reserve(&key(), 3).await);
        setup.now.set(DAY3);
        assert!(setup.restarted().reserve(&key(), 3).await);
    });
}

#[test]
fn needs_its_own_readable_anchor() {
    local(async {
        let setup = Setup::started_yesterday().await;
        let good = setup.read_anchor();
        fs::remove_file(&setup.anchor_file).unwrap();
        assert!(!setup.restarted().reserve(&key(), 3).await);
        for text in [
            "not json".to_owned(),
            with(&good, "extra", json!(1)),
            with(&good, "budgetId", json!("00000000-0000-4000-8000-000000000000")),
        ] {
            fs::write(&setup.anchor_file, &text).unwrap();
            assert!(!setup.restarted().reserve(&key(), 3).await, "{text}");
        }
        fs::write(&setup.anchor_file, good.to_string()).unwrap();
        assert!(setup.restarted().reserve(&key(), 3).await);
        assert_eq!(setup.read_anchor()["sequence"], json!(1));
    });
}

#[test]
fn needs_its_two_directories_apart() {
    let setup = Setup::new();
    let DaemonJudgeBudgetDirs { state_dir, anchor_dir } = setup.dirs();
    for (state_dir, anchor_dir) in [
        (state_dir.clone(), state_dir.clone()),
        (state_dir.clone(), format!("{state_dir}/anchor")),
        (format!("{anchor_dir}/state"), anchor_dir.clone()),
    ] {
        let dirs = DaemonJudgeBudgetDirs { state_dir, anchor_dir };
        let Err(error) = daemon_judge_budget(&dirs, DaemonJudgeBudgetOptions::default()) else {
            panic!("{dirs:?} was accepted");
        };
        assert!(error.message().contains("outside"));
    }
    // A name that only starts the same is another directory.
    let dirs = DaemonJudgeBudgetDirs {
        anchor_dir: format!("{state_dir}-anchor"),
        state_dir,
    };
    assert!(daemon_judge_budget(&dirs, DaemonJudgeBudgetOptions::default()).is_ok());
}

#[test]
fn never_says_it_is_ready_for_activation() {
    local(async {
        let setup = Setup::started_yesterday().await;
        let budget = setup.budget();
        assert!(!budget.durable());
        assert!(budget.reserve(&key(), 3).await);
        assert!(!budget.durable());
    });
}

/// Writes for real and records each step, or fails one.
#[derive(Default)]
struct Recording {
    steps: RefCell<Vec<&'static str>>,
    fail: Option<&'static str>,
}

impl Recording {
    fn step(&self, step: &'static str) -> Result<()> {
        if self.fail == Some(step) {
            return Err(OrreryError::plain("EIO"));
        }
        self.steps.borrow_mut().push(step);
        Ok(())
    }
}

#[async_trait(?Send)]
impl JudgeBudgetIo for Recording {
    async fn write_synced(&self, path: &str, text: &str) -> Result<()> {
        self.step("write")?;
        PlainJudgeBudgetIo.write_synced(path, text).await
    }

    async fn rename(&self, from: &str, to: &str) -> Result<()> {
        self.step("rename")?;
        PlainJudgeBudgetIo.rename(from, to).await
    }

    async fn sync_directory(&self, _dir: &str) -> Result<()> {
        self.step("sync-dir")
    }
}

#[test]
fn acknowledges_only_once_the_budget_and_then_its_anchor_are_committed() {
    local(async {
        let setup = Setup::started_yesterday().await;
        let io = Rc::new(Recording::default());
        assert!(setup.on(Rc::clone(&io) as _).reserve(&key(), 3).await);
        let one = ["write", "rename", "sync-dir"];
        assert_eq!(*io.steps.borrow(), [one, one].concat());

        for fail in one {
            let before = setup.text();
            let io = Rc::new(Recording {
                fail: Some(fail),
                ..Recording::default()
            });
            assert!(!setup.on(io).reserve(&key(), 3).await, "{fail}");
            if fail != "sync-dir" {
                assert_eq!(setup.text(), before);
            }
        }
        // No temporary file is left.
        assert_eq!(fs::read_dir(setup.file.parent().unwrap()).unwrap().count(), 1);
    });
}

/// A platform with its own replacement: the other steps are not for it.
#[derive(Default)]
struct Replacing {
    replaced: RefCell<Vec<String>>,
    fail: Cell<bool>,
}

#[async_trait(?Send)]
impl JudgeBudgetIo for Replacing {
    async fn write_synced(&self, _path: &str, _text: &str) -> Result<()> {
        unreachable!("the platform replaces")
    }

    async fn rename(&self, _from: &str, _to: &str) -> Result<()> {
        unreachable!("the platform replaces")
    }

    async fn sync_directory(&self, _dir: &str) -> Result<()> {
        unreachable!("the platform replaces")
    }

    fn replace<'a>(&'a self, path: &'a str, text: &'a str) -> Option<LocalBoxFuture<'a, Result<()>>> {
        Some(Box::pin(async move {
            if self.fail.get() {
                return Err(OrreryError::plain("refused"));
            }
            fs::write(path, text).unwrap();
            self.replaced.borrow_mut().push(path.to_owned());
            Ok(())
        }))
    }
}

#[test]
fn a_platforms_own_replacement_is_used_instead_and_must_succeed() {
    local(async {
        let setup = Setup::started_yesterday().await;
        let io = Rc::new(Replacing::default());
        let budget = setup.on(Rc::clone(&io) as _);
        assert!(budget.reserve(&key(), 3).await);
        let replaced: Vec<PathBuf> = io.replaced.borrow().iter().map(PathBuf::from).collect();
        assert_eq!(replaced, [setup.file.clone(), setup.anchor_file.clone()]);
        assert_eq!(setup.read()["sequence"], json!(1));
        io.fail.set(true);
        let before = setup.text();
        assert!(!budget.reserve(&key(), 3).await);
        assert_eq!(setup.text(), before);
        assert_eq!(budget.replace().await, JudgeBudgetInitResult::Uncertain);
    });
}

#[test]
fn a_refused_storage_check_reads_and_writes_nothing() {
    local(async {
        let setup = Setup::started_yesterday().await;
        let before = setup.text();
        let checked = |answers: &'static [bool]| {
            let at = Cell::new(0);
            setup.with(DaemonJudgeBudgetOptions {
                check: Some(Rc::new(move || {
                    let answer = answers.get(at.replace(at.get() + 1)).copied();
                    Box::pin(async move { answer.ok_or_else(|| OrreryError::plain("no answer")) })
                })),
                ..DaemonJudgeBudgetOptions::default()
            })
        };
        // Before the lock, under it, and just before each of the two renames; a failure refuses too.
        for answers in [&[][..], &[false], &[true, false], &[true, true, false]] {
            assert!(!checked(answers).reserve(&key(), 3).await);
            let storage = not_started(JudgeBudgetInitRefusal::Storage);
            assert_eq!(checked(answers).replace().await, storage);
            assert_eq!(setup.text(), before);
        }
        assert_eq!(
            checked(&[true, true, true, false]).replace().await,
            JudgeBudgetInitResult::Uncertain
        );
        assert!(!setup.restarted().reserve(&key(), 3).await);
    });
}

#[test]
fn parallel_reservations_never_pass_the_limit() {
    local(async {
        let setup = Setup::started_yesterday().await;
        let all: Vec<_> = (0..12)
            .map(|_| {
                let budget = setup.budget();
                tokio::task::spawn_local(async move { budget.reserve(&key(), 5).await })
            })
            .collect();
        let mut reserved = 0;
        for one in all {
            reserved += i32::from(one.await.unwrap());
        }
        assert_eq!(reserved, 5);
        let read = setup.read();
        assert_eq!((&read["counts"], &read["sequence"]), (&json!({ key(): 5 }), &json!(5)));
    });
}

#[test]
fn a_new_budget_never_starts_before_a_recorded_day() {
    local(async {
        let setup = Setup::started_yesterday().await;
        assert!(setup.reserve(3).await);
        let before = setup.text();
        setup.now.set(DAY1);
        let clock = not_started(JudgeBudgetInitRefusal::Clock);
        assert_eq!(setup.budget().replace().await, clock);
        assert_eq!(setup.text(), before);
        // The budget file gone, the anchor still records the later day.
        fs::remove_file(&setup.file).unwrap();
        assert_eq!(setup.budget().initialize().await, clock);
        setup.now.set(DAY2);
        assert_eq!(setup.budget().initialize().await, started("2026-11-23"));
        assert!(!setup.reserve(3).await);
        setup.now.set(DAY3);
        assert!(setup.reserve(3).await);
        let anchor = setup.read_anchor();
        assert_eq!((&anchor["day"], &anchor["sequence"]), (&json!("2026-11-24"), &json!(1)));
        // And a reservation refuses a clock before the anchor's day.
        setup.now.set(DAY2);
        assert!(!setup.reserve(3).await);
    });
}

#[test]
fn an_unreadable_anchor_cannot_vouch_for_a_floor() {
    local(async {
        let setup = Setup::started_yesterday().await;
        let before = setup.text();
        fs::write(&setup.anchor_file, "{").unwrap();
        assert_eq!(
            setup.budget().replace().await,
            not_started(JudgeBudgetInitRefusal::Anchor)
        );
        assert_eq!(setup.text(), before);
        assert_eq!(fs::read_to_string(&setup.anchor_file).unwrap(), "{");
    });
}

#[test]
fn inspecting_changes_nothing_and_checks_the_clock_as_a_reservation_does() {
    local(async {
        let setup = Setup::new();
        let inspect = async || setup.budget().inspect().await;
        assert_eq!(inspect().await, JudgeBudgetState::Uninitialized);
        assert!(fs::read_dir(setup.state.path()).unwrap().next().is_none());
        setup.budget().initialize().await;
        let ready = |first_day_spent| JudgeBudgetState::Ready {
            day: "2026-11-22".into(),
            initialized_day: "2026-11-22".into(),
            first_day_spent,
        };
        assert_eq!(inspect().await, ready(true));
        setup.now.set(DAY2);
        let files = (setup.text(), setup.read_anchor());
        assert_eq!(inspect().await, ready(false));
        assert_eq!((setup.text(), setup.read_anchor()), files);
        for now in [DAY1 - DAY_MS, f64::NAN] {
            setup.now.set(now);
            assert_eq!(inspect().await, refused(JudgeBudgetRefusal::Clock));
        }
        setup.now.set(DAY2);
        fs::remove_file(&setup.anchor_file).unwrap();
        assert_eq!(inspect().await, refused(JudgeBudgetRefusal::Anchor));
        fs::write(&setup.file, "{").unwrap();
        assert_eq!(inspect().await, refused(JudgeBudgetRefusal::Unreadable));
    });
}
