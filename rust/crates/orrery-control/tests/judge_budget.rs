//! #701 item 2: the daemon's qualified judge budget. Durable only on Linux and macOS, with an anchor
//! directory Orrery chose, physically separate from the store (real paths, and device and inode up to the
//! root), outside every supported restore, and unchanged before each reservation. Real temporary
//! directories. From packages/daemon/test/judge-budget-701.test.ts.

use orrery_base::node_path::join;
use orrery_control::judge_budget::{
    JudgeBudgetEnvironment, QualifiedJudgeBudget, QualifiedJudgeBudgetOptions, describe_judge_budget_unavailable,
    judge_budget_anchor_dir, judge_budget_anchor_root, qualified_judge_budget, supported_restore_roots,
};
use orrery_control::judge_budget::{JudgeBudgetUnavailableReason, QualifiedJudgeBudgetReason};
use orrery_judge::judge_budget::{JUDGE_BUDGET_ANCHOR_FILENAME, JUDGE_BUDGET_FILENAME};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

const WORKSPACE: &str = "0b8f6c1e-6f6e-4a8e-9d0e-3c3f8b7a2d11";

fn environment(platform: &'static str, home: &str, env: &[(&str, &str)]) -> JudgeBudgetEnvironment {
    JudgeBudgetEnvironment {
        platform: Some(platform),
        home: Some(home.to_owned()),
        env: Some(env.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()),
    }
}

/// `durable`, or why not.
fn outcome(result: &QualifiedJudgeBudget) -> &'static str {
    match result {
        QualifiedJudgeBudget::Durable { .. } => "durable",
        QualifiedJudgeBudget::Unavailable { reason } => reason.as_str(),
    }
}

#[test]
fn the_anchor_is_in_the_state_directory_on_linux_application_support_on_macos_and_local_app_data_on_windows() {
    const ANCHORS: &str = "orca-judge-budget-anchors"; // rename-keep: persisted name kept on purpose
    let root = |platform, home, env| judge_budget_anchor_root(&environment(platform, home, env));
    assert_eq!(
        root("linux", "/home/a", &[("XDG_STATE_HOME", "/state")]),
        Some(join(&["/state", ANCHORS]))
    );
    assert_eq!(
        root("linux", "/home/a", &[("XDG_STATE_HOME", "rel")]),
        Some(join(&["/home/a/.local/state", ANCHORS]))
    );
    assert_eq!(
        root("darwin", "/Users/a", &[]),
        Some(join(&["/Users/a/Library/Application Support", ANCHORS]))
    );
    assert_eq!(root("win32", r"C:\Users\a", &[]), None);
    assert_eq!(root("win32", r"C:\Users\a", &[("LOCALAPPDATA", "rel")]), None);

    let dir = |id: &str, platform, home, env| judge_budget_anchor_dir(id, &environment(platform, home, env));
    let upper = WORKSPACE.to_uppercase();
    let local = [("LOCALAPPDATA", r"C:\Users\a\AppData\Local")];
    assert_eq!(
        dir(&upper, "win32", r"C:\Users\a", &local),
        Some(format!(
            r"C:\Users\a\AppData\Local\Orrery\judge-budget-anchors\{WORKSPACE}"
        ))
    );
    assert_eq!(
        dir(&upper, "linux", "/h", &[]),
        Some(join(&["/h/.local/state", ANCHORS, WORKSPACE]))
    );
    assert_eq!(dir("../x", "linux", "/h", &[]), None);
}

#[test]
fn every_supported_restore_writes_in_the_store_or_the_store_converted_beside_it() {
    assert_eq!(
        supported_restore_roots("/w/.orrery"),
        ["/w/.orrery", "/w/.orrery-sqlite"]
    );
}

#[test]
fn the_budget_and_its_anchor_share_a_subdirectory_name() {
    assert_eq!(JUDGE_BUDGET_FILENAME[0], JUDGE_BUDGET_ANCHOR_FILENAME[0]);
}

#[test]
fn windows_and_any_other_platform_is_unavailable() {
    local(async {
        for platform in ["win32", "freebsd", "aix"] {
            let options = QualifiedJudgeBudgetOptions {
                store_dir: std::env::temp_dir().to_str().unwrap().to_owned(),
                workspace_id: WORKSPACE.to_owned(),
                environment: JudgeBudgetEnvironment {
                    platform: Some(platform),
                    ..JudgeBudgetEnvironment::default()
                },
                ..QualifiedJudgeBudgetOptions::default()
            };
            assert_eq!(outcome(&qualified_judge_budget(&options).await), "platform");
        }
        let words = describe_judge_budget_unavailable(JudgeBudgetUnavailableReason::Platform);
        assert!(words.contains("Windows is not supported"), "{words}");
    });
}

#[test]
fn every_reason_has_its_own_name_and_words() {
    use JudgeBudgetUnavailableReason::{Anchor, NotSeparate, Platform, Store, Workspace};
    let named: [(QualifiedJudgeBudgetReason, &str, &str); 6] = [
        (Platform.into(), "platform", "cannot be kept durably on this platform"),
        (Workspace.into(), "workspace", "no valid workspace identity"),
        (Store.into(), "store", "The store directory is missing"),
        (Anchor.into(), "anchor", "could not create or trust"),
        (NotSeparate.into(), "not-separate", "inside the store"),
        (
            QualifiedJudgeBudgetReason::NotReady,
            "not-ready",
            "has not been created, or it was refused",
        ),
    ];
    for (reason, name, words) in named {
        assert_eq!(reason.as_str(), name);
        assert!(describe_judge_budget_unavailable(reason).contains(words), "{name}");
    }
}

/// What the machine itself does. Unix only, as in the TypeScript.
#[cfg(unix)]
mod disk {
    use std::cell::{Cell, RefCell};
    use std::fs::{self, DirBuilder, OpenOptions, Permissions};
    use std::io::Write as _;
    use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _, symlink};
    use std::path::Path;
    use std::rc::Rc;

    use async_trait::async_trait;
    use orrery_base::{OrreryError, Result};
    use orrery_control::judge_budget::{
        JUDGE_BUDGET_WINDOWS_DURABLE, JudgeBudgetInspection, OwnerJudgeBudget, WindowsLedgerBoundary,
        existing_judge_budget, inspect_judge_budget,
    };
    use orrery_judge::judge_budget::{
        JudgeBudget, JudgeBudgetInitRefusal, JudgeBudgetInitResult, JudgeBudgetIo, JudgeBudgetState, judge_budget_key,
    };
    use pretty_assertions::assert_eq;
    use tempfile::TempDir;

    use super::*;

    const DAY1: f64 = 1_795_341_600_000.0; // 2026-11-22T10:00:00Z
    const DAY2: f64 = DAY1 + 86_400_000.0;
    const DAY3: f64 = DAY2 + 86_400_000.0;

    fn key() -> String {
        judge_budget_key("https://judge.example/v1/messages", "secret:judge-key")
    }

    fn started(day: &str) -> JudgeBudgetInitResult {
        JudgeBudgetInitResult::Initialized { day: day.to_owned() }
    }

    fn not_started(reason: JudgeBudgetInitRefusal) -> JudgeBudgetInitResult {
        JudgeBudgetInitResult::Refused { reason }
    }

    fn real(path: &str) -> String {
        fs::canonicalize(path).unwrap().to_str().unwrap().to_owned()
    }

    fn names(dir: &str) -> Vec<String> {
        let entries = fs::read_dir(dir).unwrap();
        let mut names: Vec<String> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn exists(path: &str) -> bool {
        Path::new(path).exists()
    }

    fn chmod(path: &str, mode: u32) {
        fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
    }

    fn mkdir_private(path: &str) {
        DirBuilder::new().mode(0o700).create(path).unwrap();
    }

    /// `writeFileSync(path, text, { flag: "wx", mode: 0o600 })`.
    fn write_new(path: &str, text: &str) {
        let mut options = OpenOptions::new();
        let mut file = options.write(true).create_new(true).mode(0o600).open(path).unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    fn copy_directory(from: &str, to: &str) {
        fs::create_dir(to).unwrap();
        for name in names(from) {
            let (from, to) = (join(&[from, &name]), join(&[to, &name]));
            if fs::metadata(&from).unwrap().is_dir() {
                copy_directory(&from, &to);
            } else {
                fs::copy(&from, &to).unwrap();
            }
        }
        fs::set_permissions(to, fs::metadata(from).unwrap().permissions()).unwrap();
    }

    /// A store and a place for its anchor, on the first day.
    struct Setup {
        root: TempDir,
        store: String,
        anchor: String,
        now: Rc<Cell<f64>>,
    }

    /// A budget that must be durable.
    struct Durable {
        budget: Rc<dyn OwnerJudgeBudget>,
        store_dir: String,
        anchor_dir: String,
    }

    impl Durable {
        #[track_caller]
        fn of(result: QualifiedJudgeBudget) -> Self {
            let got = outcome(&result);
            let QualifiedJudgeBudget::Durable {
                budget,
                store_dir,
                anchor_dir,
            } = result
            else {
                panic!("expected durable, got {got}");
            };
            Self {
                budget,
                store_dir,
                anchor_dir,
            }
        }

        async fn reserve(&self, limit: i64) -> bool {
            self.budget.reserve(&key(), limit).await
        }
    }

    impl Setup {
        fn new(anchor: &[&str]) -> Self {
            let root = TempDir::new().unwrap();
            let at = |parts: &[&str]| join(&[&[root.path().to_str().unwrap()], parts].concat());
            let store = at(&["workspace", ".orrery"]);
            fs::create_dir_all(&store).unwrap();
            Self {
                store,
                anchor: at(&[anchor, &[WORKSPACE]].concat()),
                root,
                now: Rc::new(Cell::new(DAY1)),
            }
        }

        fn at(&self, name: &str) -> String {
            join(&[self.root.path().to_str().unwrap(), name])
        }

        fn budget_file(&self) -> String {
            join(&[&self.store, &JUDGE_BUDGET_FILENAME.join("/")])
        }

        fn anchor_file(&self) -> String {
            join(&[&self.anchor, &JUDGE_BUDGET_ANCHOR_FILENAME.join("/")])
        }

        fn budget_text(&self) -> String {
            fs::read_to_string(self.budget_file()).unwrap()
        }

        fn options(&self) -> QualifiedJudgeBudgetOptions {
            let now = Rc::clone(&self.now);
            QualifiedJudgeBudgetOptions {
                store_dir: self.store.clone(),
                workspace_id: WORKSPACE.to_owned(),
                anchor_dir: Some(self.anchor.clone()),
                now: Some(Rc::new(move || now.get())),
                ..QualifiedJudgeBudgetOptions::default()
            }
        }

        async fn qualify_at(&self, store: &str, anchor: &str) -> &'static str {
            let options = QualifiedJudgeBudgetOptions {
                store_dir: store.to_owned(),
                anchor_dir: Some(anchor.to_owned()),
                ..self.options()
            };
            outcome(&qualified_judge_budget(&options).await)
        }

        async fn anchored_at(&self, anchor: &str) -> &'static str {
            self.qualify_at(&self.store, anchor).await
        }

        async fn durable(&self) -> Durable {
            Durable::of(qualified_judge_budget(&self.options()).await)
        }

        async fn with_io(&self, io: impl JudgeBudgetIo + 'static) -> Durable {
            let options = QualifiedJudgeBudgetOptions {
                io: Some(Rc::new(io)),
                ..self.options()
            };
            Durable::of(qualified_judge_budget(&options).await)
        }

        /// A budget started on the first day, on the second.
        async fn started_yesterday(&self) -> Durable {
            let q = self.durable().await;
            assert_eq!(q.budget.initialize().await, started("2026-11-22"));
            self.now.set(DAY2);
            q
        }

        async fn inspect(&self) -> JudgeBudgetInspection {
            inspect_judge_budget(&self.options()).await
        }

        /// Whether the anchor directory is there, and what the budget is.
        async fn eligible(&self) -> (bool, JudgeBudgetState) {
            match self.inspect().await {
                JudgeBudgetInspection::Eligible {
                    anchor_created, budget, ..
                } => (anchor_created, budget),
                refused => panic!("expected eligible, got {refused:?}"),
            }
        }
    }

    fn on_this_machine() -> Setup {
        Setup::new(&["state", "anchors"])
    }

    #[test]
    fn session_preparation_creates_no_budget_and_hands_out_only_an_initialized_ready_one() {
        local(async {
            let setup = on_this_machine();
            let existing = async || existing_judge_budget(&setup.options()).await;
            // Nothing created yet: not ready, and still nothing on disk (no anchor directory, no budget
            // file, no lock).
            let before = names(&setup.store);
            assert!(!exists(&setup.anchor));
            assert_eq!(outcome(&existing().await), "not-ready");
            assert_eq!(names(&setup.store), before);
            assert!(!exists(&setup.anchor));
            // The owner's explicit step creates it; preparation then gets it, still without creating
            // anything more.
            assert_eq!(setup.durable().await.budget.initialize().await, started("2026-11-22"));
            let listing = || (names(&setup.anchor), names(&setup.store));
            let initialized = listing();
            assert_eq!(outcome(&existing().await), "durable");
            assert_eq!(listing(), initialized);
        });
    }

    #[test]
    fn separate_private_directories_are_durable_the_first_day_is_spent_and_the_next_is_counted() {
        local(async {
            let setup = on_this_machine();
            let q = setup.durable().await;
            // What the judge takes.
            let judges: Rc<dyn JudgeBudget> = q.budget.clone();
            assert!(judges.durable());
            assert_eq!(q.anchor_dir, real(&setup.anchor));
            // Nothing initialized yet.
            assert!(!q.reserve(2).await);
            assert_eq!(q.budget.initialize().await, started("2026-11-22"));
            // The day initialized counts as spent.
            assert!(!q.reserve(2).await);
            setup.now.set(DAY2);
            assert!(judges.reserve(&key(), 2).await);
            // A restart: a new qualified budget over the same files keeps the count.
            assert!(setup.durable().await.reserve(2).await);
            assert!(!setup.durable().await.reserve(2).await);
            let anchor = fs::read_to_string(setup.anchor_file()).unwrap();
            assert!(anchor.contains(r#""sequence":2"#), "{anchor}");
        });
    }

    #[test]
    fn the_anchor_directory_is_created_owner_only() {
        local(async {
            let setup = on_this_machine();
            setup.durable().await;
            let mode = fs::metadata(&setup.anchor).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        });
    }

    #[test]
    fn an_anchor_inside_the_store_or_the_converted_store_is_refused_before_anything_is_created() {
        local(async {
            let setup = on_this_machine();
            let inside = join(&[&setup.store, "anchor"]);
            let converted = format!("{}-sqlite", setup.store);
            assert_eq!(setup.anchored_at(&inside).await, "not-separate");
            assert_eq!(setup.anchored_at(&format!("{converted}/anchor")).await, "not-separate");
            assert_eq!(setup.anchored_at(&setup.store).await, "not-separate");
            assert!(!exists(&inside));
            assert!(!exists(&converted));
        });
    }

    #[test]
    fn a_store_inside_the_anchor_is_refused() {
        local(async {
            let setup = on_this_machine();
            let store = setup.at("outer/store");
            fs::create_dir_all(&store).unwrap();
            assert_eq!(setup.qualify_at(&store, &setup.at("outer")).await, "not-separate");
        });
    }

    #[test]
    fn a_link_that_leads_the_anchor_into_the_store_is_refused_before_anything_is_created() {
        local(async {
            let setup = on_this_machine();
            let inside = join(&[&setup.store, "inside"]);
            fs::create_dir(&inside).unwrap();
            symlink(&inside, setup.at("alias")).unwrap();
            assert_eq!(setup.anchored_at(&setup.at("alias/anchor")).await, "not-separate");
            assert!(!exists(&join(&[&inside, "anchor"])));
        });
    }

    #[test]
    fn a_store_reached_through_a_link_is_compared_at_its_real_path() {
        local(async {
            let setup = on_this_machine();
            symlink(setup.at("workspace"), setup.at("ws-alias")).unwrap();
            let store = setup.at("ws-alias/.orrery");
            let options = QualifiedJudgeBudgetOptions {
                store_dir: store.clone(),
                ..setup.options()
            };
            let q = Durable::of(qualified_judge_budget(&options).await);
            assert_eq!(q.store_dir, real(&setup.store));
            let inside = setup.at("workspace/.orrery/a");
            assert_eq!(setup.qualify_at(&store, &inside).await, "not-separate");
        });
    }

    #[test]
    fn an_anchor_that_is_a_link_or_open_to_others_is_refused() {
        local(async {
            let setup = on_this_machine();
            mkdir_private(&setup.at("real-anchor"));
            symlink(setup.at("real-anchor"), setup.at("link-anchor")).unwrap();
            assert_eq!(setup.anchored_at(&setup.at("link-anchor")).await, "anchor");
            fs::create_dir(setup.at("open-anchor")).unwrap();
            chmod(&setup.at("open-anchor"), 0o755);
            assert_eq!(setup.anchored_at(&setup.at("open-anchor")).await, "anchor");
        });
    }

    #[test]
    fn an_anchor_that_is_a_file_is_refused() {
        local(async {
            let setup = on_this_machine();
            write_new(&setup.at("file-anchor"), "");
            assert_eq!(setup.anchored_at(&setup.at("file-anchor")).await, "anchor");
        });
    }

    #[test]
    fn a_missing_or_linked_store_is_refused() {
        local(async {
            let setup = on_this_machine();
            assert_eq!(setup.qualify_at(&setup.at("nowhere"), &setup.anchor).await, "store");
            symlink(&setup.store, setup.at("store-link")).unwrap();
            assert_eq!(setup.qualify_at(&setup.at("store-link"), &setup.anchor).await, "store");
        });
    }

    #[test]
    fn a_workspace_identity_that_is_not_one_is_refused() {
        local(async {
            let options = QualifiedJudgeBudgetOptions {
                store_dir: on_this_machine().store,
                workspace_id: "../../etc".to_owned(),
                ..QualifiedJudgeBudgetOptions::default()
            };
            assert_eq!(outcome(&qualified_judge_budget(&options).await), "workspace");
        });
    }

    #[test]
    fn restoring_the_store_cannot_hand_back_spent_budget_and_only_a_reset_starts_again_spent() {
        local(async {
            let setup = on_this_machine();
            let q = setup.started_yesterday().await;
            assert!(q.reserve(3).await);
            // A whole-store backup after one call.
            let (backup, replaced) = (setup.at("backup"), setup.at("replaced"));
            copy_directory(&setup.store, &backup);
            assert!(q.reserve(3).await);
            assert!(q.reserve(3).await);
            // Spent.
            assert!(!q.reserve(3).await);
            // Restore the store as it was (a new directory in its place), and restart.
            fs::rename(&setup.store, &replaced).unwrap();
            copy_directory(&backup, &setup.store);
            // The old object: the store is another directory now.
            assert!(!q.reserve(3).await);
            // The anchor is ahead: refused, not two calls back.
            assert!(!setup.durable().await.reserve(3).await);
            // The budget file alone, restored in place: refused the same way.
            fs::remove_dir_all(&setup.store).unwrap();
            fs::rename(&replaced, &setup.store).unwrap();
            fs::copy(join(&[&backup, &JUDGE_BUDGET_FILENAME.join("/")]), setup.budget_file()).unwrap();
            assert!(!setup.durable().await.reserve(3).await);
            // The owner's reset: a new budget whose first day is spent.
            fs::remove_file(setup.budget_file()).unwrap();
            let reset = setup.durable().await;
            assert_eq!(reset.budget.initialize().await, started("2026-11-23"));
            assert!(!reset.reserve(3).await);
            setup.now.set(DAY3);
            assert!(reset.reserve(3).await);
        });
    }

    #[test]
    fn an_anchor_directory_swapped_after_construction_refuses_every_call() {
        local(async {
            let setup = on_this_machine();
            let q = setup.started_yesterday().await;
            assert!(q.reserve(5).await);
            let old = format!("{}.old", setup.anchor);
            fs::rename(&setup.anchor, &old).unwrap();
            copy_directory(&old, &setup.anchor);
            chmod(&setup.anchor, 0o700);
            assert!(!q.reserve(5).await);
            assert_eq!(q.budget.replace().await, not_started(JudgeBudgetInitRefusal::Storage));
        });
    }

    #[test]
    fn a_budget_subdirectory_replaced_by_a_link_refuses_every_call() {
        local(async {
            let setup = on_this_machine();
            let q = setup.started_yesterday().await;
            let sub = join(&[&setup.store, "review-judge"]);
            fs::rename(&sub, setup.at("moved")).unwrap();
            symlink(setup.at("moved"), &sub).unwrap();
            assert!(!q.reserve(5).await);
        });
    }

    #[test]
    fn an_anchor_ledger_folder_linked_into_the_converted_store_refuses_and_leaves_the_ledger() {
        local(async {
            let setup = on_this_machine();
            let q = setup.started_yesterday().await;
            assert!(q.reserve(5).await);
            let converted = format!("{}-sqlite", setup.store);
            fs::create_dir(&converted).unwrap();
            let sub = join(&[&setup.anchor, "review-judge"]);
            let moved = join(&[&converted, "review-judge"]);
            fs::rename(&sub, &moved).unwrap();
            symlink(&moved, &sub).unwrap();
            let before = setup.budget_text();
            assert!(!q.reserve(5).await);
            assert_eq!(setup.budget_text(), before);
        });
    }

    #[test]
    fn an_anchor_reached_through_a_link_into_the_converted_store_is_refused_by_its_real_path() {
        local(async {
            let setup = on_this_machine();
            let converted = format!("{}-sqlite", setup.store);
            fs::create_dir(&converted).unwrap();
            symlink(&converted, setup.at("conv-alias")).unwrap();
            assert_eq!(setup.anchored_at(&setup.at("conv-alias/anchor")).await, "not-separate");
            assert!(!exists(&join(&[&converted, "anchor"])));
        });
    }

    /// Between the write of the budget and its rename, the anchor's ledger folder becomes a link into the
    /// store.
    struct SwapMidCommit {
        store: String,
        sub: String,
    }

    #[async_trait(?Send)]
    impl JudgeBudgetIo for SwapMidCommit {
        async fn write_synced(&self, path: &str, text: &str) -> Result<()> {
            write_new(path, text);
            if path.starts_with(&join(&[&self.store, "review-judge"])) {
                let elsewhere = join(&[&self.store, "elsewhere"]);
                let moved = join(&[&elsewhere, "review-judge"]);
                fs::create_dir(&elsewhere).unwrap();
                fs::rename(&self.sub, &moved).unwrap();
                symlink(&moved, &self.sub).unwrap();
            }
            Ok(())
        }

        async fn rename(&self, from: &str, to: &str) -> Result<()> {
            fs::rename(from, to).unwrap();
            Ok(())
        }

        async fn sync_directory(&self, _dir: &str) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_swap_mid_commit_is_seen_just_before_the_rename_and_keeps_the_old_ledger() {
        local(async {
            let setup = on_this_machine();
            setup.started_yesterday().await;
            let before = setup.budget_text();
            let io = SwapMidCommit {
                // The ledger is written at the store's real path.
                store: real(&setup.store),
                sub: join(&[&setup.anchor, "review-judge"]),
            };
            let q = setup.with_io(io).await;
            assert!(!q.reserve(5).await);
            // The swap happened.
            assert!(exists(&join(&[&setup.store, "elsewhere", "review-judge"])));
            assert_eq!(setup.budget_text(), before);
        });
    }

    /// The rename onto a file of this name fails.
    struct FailingRename(&'static str);

    #[async_trait(?Send)]
    impl JudgeBudgetIo for FailingRename {
        async fn write_synced(&self, path: &str, text: &str) -> Result<()> {
            write_new(path, text);
            Ok(())
        }

        async fn rename(&self, from: &str, to: &str) -> Result<()> {
            if to.ends_with(self.0) {
                return Err(OrreryError::plain("disk full"));
            }
            fs::rename(from, to).unwrap();
            Ok(())
        }

        async fn sync_directory(&self, _dir: &str) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn replace_changes_nothing_before_the_rename_and_is_reported_uncertain_after_it() {
        local(async {
            let setup = on_this_machine();
            let q = setup.started_yesterday().await;
            assert!(q.reserve(5).await);
            let before = setup.budget_text();
            // The budget's own rename fails: reported as a change that may have begun, never as nothing
            // changed.
            let failing = setup.with_io(FailingRename("budget.json")).await;
            assert_eq!(failing.budget.replace().await, JudgeBudgetInitResult::Uncertain);
            assert_eq!(setup.budget_text(), before);
            // A clock that cannot be read: refused before anything, the old budget still counting.
            setup.now.set(f64::NAN);
            assert_eq!(q.budget.replace().await, not_started(JudgeBudgetInitRefusal::Clock));
            setup.now.set(DAY2);
            assert_eq!(setup.budget_text(), before);
            assert!(q.reserve(5).await);
            // The anchor's commit fails after the budget was replaced: uncertain, and calls are refused
            // until a reset succeeds.
            let failing = setup.with_io(FailingRename("budget-anchor.json")).await;
            assert_eq!(failing.budget.replace().await, JudgeBudgetInitResult::Uncertain);
            assert!(!q.reserve(5).await);
            assert_eq!(q.budget.replace().await, started("2026-11-23"));
            // The replacement's first day is spent.
            assert!(!q.reserve(5).await);
            setup.now.set(DAY3);
            assert!(q.reserve(5).await);
        });
    }

    #[test]
    fn inspection_is_read_only_and_tells_uninitialized_ready_and_refused_apart() {
        local(async {
            let setup = on_this_machine();
            assert_eq!(setup.eligible().await, (false, JudgeBudgetState::Uninitialized));
            assert!(!exists(&setup.anchor));
            assert!(!exists(&join(&[&setup.store, "review-judge"])));
            let inside = QualifiedJudgeBudgetOptions {
                anchor_dir: Some(join(&[&setup.store, "a"])),
                ..setup.options()
            };
            assert_eq!(
                inspect_judge_budget(&inside).await,
                JudgeBudgetInspection::Unavailable {
                    reason: JudgeBudgetUnavailableReason::NotSeparate
                }
            );
            let q = setup.durable().await;
            assert_eq!(setup.eligible().await, (true, JudgeBudgetState::Uninitialized));
            q.budget.initialize().await;
            let listing = || [&setup.store, &setup.anchor].map(|dir| names(&join(&[dir, "review-judge"])));
            let files = listing();
            let ready = JudgeBudgetState::Ready {
                day: "2026-11-22".to_owned(),
                initialized_day: "2026-11-22".to_owned(),
                first_day_spent: true,
            };
            assert_eq!(setup.eligible().await, (true, ready));
            // No lock or temporary file left.
            assert_eq!(listing(), files);
            let is_refused = async || matches!(setup.eligible().await, (true, JudgeBudgetState::Refused { .. }));
            fs::remove_file(setup.anchor_file()).unwrap();
            assert!(is_refused().await);
            fs::write(setup.budget_file(), "{").unwrap();
            assert!(is_refused().await);
        });
    }

    #[test]
    fn a_budget_file_whose_anchor_directory_is_gone_is_refused() {
        local(async {
            let setup = on_this_machine();
            setup.started_yesterday().await;
            fs::remove_dir_all(&setup.anchor).unwrap();
            let (anchor_created, budget) = setup.eligible().await;
            assert!(!anchor_created);
            assert!(matches!(budget, JudgeBudgetState::Refused { .. }), "{budget:?}");
        });
    }

    // Windows (#701): the ledger goes through the first-run native layer. Here a recording stand-in plays
    // that layer on this machine's file system; the real layer's own checks run in its own tests.

    #[derive(Default)]
    struct Recording {
        calls: RefCell<Vec<String>>,
        /// The directory it refuses.
        refused: RefCell<Option<String>>,
        broken: Cell<bool>,
    }

    impl Recording {
        fn record(&self, call: &str, path: &str) {
            self.calls.borrow_mut().push(format!("{call} {path}"));
        }

        fn count(&self, call: &str) -> usize {
            self.calls.borrow().iter().filter(|made| *made == call).count()
        }

        fn only(&self, call: &str) -> Vec<String> {
            let calls = self.calls.borrow();
            calls.iter().filter(|made| made.starts_with(call)).cloned().collect()
        }

        fn refuse(&self, dir: Option<&str>) {
            self.refused.replace(dir.map(str::to_owned));
        }
    }

    impl WindowsLedgerBoundary for Recording {
        fn directory(&self, path: &str) -> Result<()> {
            self.record("directory", path);
            if self.refused.borrow().as_deref() == Some(path) {
                return Err(OrreryError::plain("refused"));
            }
            Ok(())
        }

        fn mkdir_private(&self, path: &str) -> Result<()> {
            self.record("mkdir", path);
            mkdir_private(path);
            Ok(())
        }

        fn replace(&self, path: &str, text: &str) -> Result<()> {
            if self.broken.get() {
                return Err(OrreryError::plain("refused"));
            }
            self.record("replace", path);
            let tmp = format!("{path}.tmp");
            write_new(&tmp, text);
            fs::rename(&tmp, path).unwrap();
            Ok(())
        }
    }

    struct Windows {
        setup: Setup,
        boundary: Rc<Recording>,
    }

    impl Windows {
        fn new() -> Self {
            let setup = Setup::new(&["local", "Orrery", "judge-budget-anchors"]);
            fs::create_dir(setup.at("local")).unwrap();
            Self {
                setup,
                boundary: Rc::default(),
            }
        }

        async fn qualify(&self, durable: Option<bool>) -> QualifiedJudgeBudget {
            let options = QualifiedJudgeBudgetOptions {
                environment: JudgeBudgetEnvironment {
                    platform: Some("win32"),
                    ..JudgeBudgetEnvironment::default()
                },
                windows: Some(self.boundary.clone()),
                windows_durable: durable,
                ..self.setup.options()
            };
            qualified_judge_budget(&options).await
        }

        async fn durable(&self) -> Durable {
            Durable::of(self.qualify(Some(true)).await)
        }

        async fn started_yesterday(&self) -> Durable {
            let q = self.durable().await;
            assert_eq!(q.budget.initialize().await, started("2026-11-22"));
            self.setup.now.set(DAY2);
            q
        }
    }

    #[test]
    fn windows_stays_unavailable_until_the_native_ledger_is_accepted() {
        const { assert!(!JUDGE_BUDGET_WINDOWS_DURABLE) };
        local(async {
            let windows = Windows::new();
            for durable in [Some(false), None] {
                assert_eq!(outcome(&windows.qualify(durable).await), "platform");
            }
            assert!(windows.boundary.calls.borrow().is_empty());
            assert!(!exists(&windows.setup.anchor));
        });
    }

    #[test]
    fn windows_creates_every_missing_anchor_level_and_commits_only_through_the_native_layer() {
        local(async {
            let windows = Windows::new();
            let (setup, calls) = (&windows.setup, &windows.boundary);
            let q = windows.durable().await;
            let created = [
                format!("mkdir {}", setup.at("local/Orrery")),
                format!("mkdir {}", setup.at("local/Orrery/judge-budget-anchors")),
                format!("mkdir {}", setup.anchor),
            ];
            assert_eq!(calls.only("mkdir"), created);
            assert_eq!(q.budget.initialize().await, started("2026-11-22"));
            // The ledger directories are created private too, and both files are written only by the native
            // replacement.
            let (store, anchor) = (real(&setup.store), real(&setup.anchor));
            assert_eq!(calls.count(&format!("mkdir {anchor}/review-judge")), 1);
            assert_eq!(calls.count(&format!("mkdir {store}/review-judge")), 1);
            let replaced = [
                format!("replace {store}/{}", JUDGE_BUDGET_FILENAME.join("/")),
                format!("replace {anchor}/{}", JUDGE_BUDGET_ANCHOR_FILENAME.join("/")),
            ];
            assert_eq!(calls.only("replace"), replaced);
            assert_eq!(names(&join(&[&setup.anchor, "review-judge"])), ["budget-anchor.json"]);
            setup.now.set(DAY2);
            calls.calls.take();
            assert!(q.reserve(1).await);
            assert!(!q.reserve(1).await);
            // Every reservation checks the anchor and its ledger directory with the native layer, before and
            // inside the lock.
            assert!(calls.count(&format!("directory {anchor}")) >= 4);
            assert!(calls.count(&format!("directory {anchor}/review-judge")) > 0);
        });
    }

    #[test]
    fn an_anchor_or_ledger_directory_the_native_layer_refuses_refuses_every_reservation() {
        local(async {
            let windows = Windows::new();
            let q = windows.started_yesterday().await;
            let anchor = real(&windows.setup.anchor);
            windows.boundary.refuse(Some(&join(&[&anchor, "review-judge"])));
            assert!(!q.reserve(5).await);
            windows.boundary.refuse(Some(&anchor));
            assert!(!q.reserve(5).await);
            // The anchor as it is given, which is where it is looked at first.
            windows.boundary.refuse(Some(&windows.setup.anchor));
            assert_eq!(outcome(&windows.qualify(Some(true)).await), "anchor");
            windows.boundary.refuse(None);
            assert!(q.reserve(5).await);
        });
    }

    #[test]
    fn a_native_replacement_that_fails_refuses_the_reservation() {
        local(async {
            let windows = Windows::new();
            let q = windows.started_yesterday().await;
            windows.boundary.broken.set(true);
            assert!(!q.reserve(5).await);
        });
    }

    #[test]
    fn a_windows_anchor_directory_that_is_a_link_is_refused() {
        local(async {
            let windows = Windows::new();
            let setup = &windows.setup;
            fs::create_dir(setup.at("elsewhere")).unwrap();
            fs::create_dir_all(setup.at("local/Orrery/judge-budget-anchors")).unwrap();
            symlink(setup.at("elsewhere"), &setup.anchor).unwrap();
            assert_eq!(outcome(&windows.qualify(Some(true)).await), "anchor");
        });
    }
}
