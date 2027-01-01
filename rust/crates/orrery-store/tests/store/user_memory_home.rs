//! From packages/store/test/user-memory-home.test.ts. The user-memory home (#1394, incubating flag
//! `project-memory`): one per OS account, outside every workspace store, holding only its owner's
//! entries placed everywhere. What restores a home (`orrery memory restore`) is tested in TypeScript
//! only: the daemon does not have it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use futures_util::future::try_join_all;
use orrery_base::{ErrorCode, Json, Result, json, node_path};
use orrery_model::MemoryEventInput;
use orrery_schema::Parse as _;
use orrery_store::generated::user_memory_home::UserMemoryHomeBackup;
use orrery_store::{
    EntryKind, MemoryAppendOptions, PosixPrivateCopy, PrivateCopyBackend, USER_MEMORY_HOME, UserMemoryHome,
    UserMemoryHomeEnvironment, UserMemoryHomeOptions, file_stores, open_user_memory_home, user_memory_home_dir,
};
use orrery_sys::crypto;
use orrery_sys::fs::{self as files, RmOptions, sync as fs};
use orrery_testkit::local;

use crate::support::{TempDir, assert_code, names_in, read, typed};

/// An entry of casey's placed everywhere, with `overrides`.
fn added(id: &str, overrides: Json) -> MemoryEventInput {
    let mut entry = json!({
        "id": id,
        "kind": "preference",
        "owner": { "kind": "user", "principal": "casey" },
        "place": { "kind": "everywhere" },
        "text": format!("text of {id}"),
        "sources": [{ "kind": "statement", "ref": "casey" }],
        "trust": "stated",
        "level": "L1",
        "status": "active",
        "visibility": "private",
        "validFrom": "2026-12-02T00:00:00Z",
        "supersedes": [],
        "copies": [],
        "origin": { "kind": "person", "actor": "casey" },
        "createdAt": "2026-12-02T00:00:00Z",
        "updatedAt": "2026-12-02T00:00:00Z",
    });
    let fields = entry.as_object_mut().unwrap();
    fields.extend(overrides.as_object().unwrap().clone());
    event("memory.added", json!({ "entry": entry }))
}

fn event(kind: &str, payload: Json) -> MemoryEventInput {
    typed(json!({ "type": kind, "origin": { "kind": "person", "actor": "casey" }, "payload": payload }))
}

fn forgotten(id: &str) -> MemoryEventInput {
    event("memory.forgotten", json!({ "entryId": id }))
}

async fn open(dir: &str) -> UserMemoryHome {
    open_as(dir, "casey").await.unwrap()
}

async fn open_as(dir: &str, owner: &str) -> Result<UserMemoryHome> {
    open_user_memory_home(dir, owner, UserMemoryHomeOptions::default()).await
}

async fn append(home: &UserMemoryHome, input: MemoryEventInput) {
    home.append(input, MemoryAppendOptions::default()).await.unwrap();
}

/// The ids of the home's entries, sorted.
async fn entries(home: &UserMemoryHome) -> Vec<String> {
    let mut ids: Vec<_> = home.state().await.unwrap().entries.keys().cloned().collect();
    ids.sort();
    ids
}

#[track_caller]
fn assert_invalid<T>(result: Result<T>) {
    assert_code(result, ErrorCode::MemoryInvalid);
}

#[track_caller]
fn assert_reason<T>(result: Result<T>, reason: &str) {
    let error = assert_code(result, ErrorCode::MemoryInvalid);
    assert_eq!(error.detail("reason"), Some(&json!(reason)), "{error:?}");
}

#[test]
fn the_home_is_in_the_accounts_state_directory_on_each_platform_and_nowhere_without_an_absolute_base() {
    let dir = |platform, home: &str, env: &[(&str, &str)]| {
        let env: HashMap<_, _> = env.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        let environment = UserMemoryHomeEnvironment {
            platform: Some(platform),
            home: Some(home.to_owned()),
            env: Some(env),
        };
        user_memory_home_dir(&environment).unwrap()
    };
    let under = |parts: &[&str]| Some(node_path::join(&[&node_path::join(parts), USER_MEMORY_HOME]));
    let default = under(&["/home/c", ".local", "state"]);
    assert_eq!(dir("linux", "/home/c", &[]), default);
    assert_eq!(dir("linux", "/home/c", &[("XDG_STATE_HOME", "/s")]), under(&["/s"]));
    assert_eq!(dir("linux", "/home/c", &[("XDG_STATE_HOME", "rel")]), default);
    assert_eq!(
        dir("darwin", "/Users/c", &[]),
        under(&["/Users/c", "Library", "Application Support"])
    );
    assert_eq!(dir("linux", "relative", &[]), None);
    assert_eq!(dir("win32", "/x", &[]), None);
    assert_eq!(dir("win32", "/x", &[("LOCALAPPDATA", "rel")]), None);
}

// No home is made private on Windows here: `open_on_windows` below has a stand-in for what does it.
#[cfg(unix)]
#[test]
fn lets_every_workspace_of_its_owner_read_what_one_of_them_wrote_and_keeps_it_out_of_their_stores() {
    let root = TempDir::new();
    let home = node_path::join(&[root.path(), "state", USER_MEMORY_HOME]);
    local(async {
        // Two daemons, one per workspace, each with its own store and its own handle on the home.
        let (a, b) = (open(&home).await, open(&home).await);
        assert_eq!(a.id(), b.id());
        assert!(crypto::is_uuid_v4(a.id()), "{}", a.id());
        let memory = |name| file_stores(&root.join(name), None, None).unwrap().memory.unwrap();
        let project = added("mem_ws", json!({ "place": { "kind": "project", "workspace": "ws-a" } }));
        memory("ws-a")
            .append("ws-a", project, MemoryAppendOptions::default())
            .await
            .unwrap();
        append(&a, added("mem_1", json!({}))).await;
        append(&b, added("mem_2", json!({}))).await;
        assert_eq!(entries(&b).await, ["mem_1", "mem_2"]);
        assert_eq!(entries(&a).await, ["mem_1", "mem_2"]);
        let seqs: Vec<_> = a.read().await.unwrap().iter().map(|event| event.seq).collect();
        assert_eq!(seqs, [0, 1]);
        assert_eq!(
            names_in(&node_path::join(&[&home, "memory"])),
            [format!("{}.jsonl", a.id())]
        );
        assert_eq!(memory("ws-b").list().await.unwrap(), Vec::<String>::new());
        assert_eq!(memory("ws-a").list().await.unwrap(), ["ws-a"]);
    });
}

// No home is made private on Windows here: `open_on_windows` below has a stand-in for what does it.
#[cfg(unix)]
#[test]
fn is_no_other_owners() {
    let root = TempDir::new();
    let home = root.join(USER_MEMORY_HOME);
    local(async {
        let mine = open(&home).await;
        append(&mine, added("mem_1", json!({}))).await;
        assert_invalid(open_as(&home, "robin").await);
        assert_invalid(open_as(&home, "").await);
        assert_invalid(open_as("relative/home", "casey").await);
        // Another account's home is its own.
        let other = node_path::join(&[root.path(), "other-account", USER_MEMORY_HOME]);
        let theirs = open_as(&other, "robin").await.unwrap();
        assert_ne!(theirs.id(), mine.id());
        assert_eq!(theirs.read().await.unwrap(), []);
        assert_eq!(entries(&open(&home).await).await, ["mem_1"]);
    });
}

fn private_file(path: &str, text: &str) {
    fs::write_file_with(path, text, files::WriteOptions::mode(0o600)).unwrap();
}

// No home is made private on Windows here: `open_on_windows` below has a stand-in for what does it.
#[cfg(unix)]
#[test]
fn never_rebinds_an_initialized_home() {
    let root = TempDir::new();
    let remove = |path: String| fs::rm(path, RmOptions::all()).unwrap();
    let damage: [(&str, &dyn Fn(&str)); 7] = [
        ("a lost owner record", &|home| remove(format!("{home}/identity/owner"))),
        ("an empty owner record", &|home| {
            private_file(&format!("{home}/identity/owner"), "")
        }),
        ("a lost identity", &|home| remove(format!("{home}/identity/id"))),
        ("a damaged identity", &|home| {
            private_file(&format!("{home}/identity/id"), "not-a-uuid\n")
        }),
        // `UUID` has no `i` flag.
        ("an identity in capitals", &|home| {
            let id = format!("{home}/identity/id");
            private_file(&id, "0F0E0D0C-0B0A-4908-8706-050403020100\n");
        }),
        ("a lost identity directory", &|home| remove(format!("{home}/identity"))),
        ("a lost marker", &|home| remove(format!("{home}/.initialized"))),
    ];
    local(async {
        for (name, harm) in damage {
            let home = root.join(&name.replace(' ', "-"));
            let opened = open(&home).await;
            append(&opened, added("mem_1", json!({}))).await;
            harm(&home);
            for principal in ["casey", "robin"] {
                assert_reason(open_as(&home, principal).await, "damaged");
            }
            // The journal is still there, untouched, for an explicit repair.
            assert_eq!(
                names_in(&format!("{home}/memory")),
                [format!("{}.jsonl", opened.id())],
                "{name}"
            );
        }
    });
}

// No home is made private on Windows here: `open_on_windows` below has a stand-in for what does it.
#[cfg(unix)]
#[test]
fn fails_closed_after_an_interrupted_first_initialization() {
    let root = TempDir::new();
    let marker = |home: &str| private_file(&format!("{home}/.initialized"), "1\n");
    let dir = |home: &str, name: &str| fs::mkdir_mode(format!("{home}/{name}"), 0o700).unwrap();
    let steps: [(&str, &dyn Fn(&str)); 5] = [
        ("marker-only", &|home| marker(home)),
        ("marker-and-identity-directory", &|home| {
            marker(home);
            dir(home, "identity");
        }),
        ("owner-recorded-no-identity-yet", &|home| {
            marker(home);
            dir(home, "identity");
            private_file(&format!("{home}/identity/owner"), "casey\n");
        }),
        ("a-journal-without-a-marker", &|home| dir(home, "memory")),
        ("an-identity-without-a-marker", &|home| dir(home, "identity")),
    ];
    local(async {
        for (name, leave) in steps {
            let home = root.join(name);
            fs::mkdir_mode(&home, 0o700).unwrap();
            leave(&home);
            assert_reason(open_as(&home, "casey").await, "damaged");
        }
    });
}

// No home is made private on Windows here: `open_on_windows` below has a stand-in for what does it.
#[cfg(unix)]
#[test]
fn keeps_only_its_owners_entries_placed_everywhere() {
    let root = TempDir::new();
    local(async {
        let home = open(&root.join(USER_MEMORY_HOME)).await;
        for overrides in [
            json!({ "owner": { "kind": "shared" } }),
            json!({ "owner": { "kind": "user", "principal": "robin" } }),
            json!({ "place": { "kind": "project", "workspace": "ws-a" } }),
            json!({ "place": { "kind": "repo", "repo": "github.com/o/r" } }),
        ] {
            assert_invalid(
                home.append(added("mem_x", overrides), MemoryAppendOptions::default())
                    .await,
            );
        }
        assert_eq!(home.read().await.unwrap(), []);
        append(&home, added("mem_1", json!({}))).await;
        append(&home, forgotten("mem_1")).await;
        assert_eq!(home.purge("mem_1").await.unwrap(), 1);
        let secret = MemoryAppendOptions {
            secrets: vec![json!("sk-secret-value")],
            ..MemoryAppendOptions::default()
        };
        let input = added("mem_2", json!({ "text": "token sk-secret-value" }));
        home.append(input, secret).await.unwrap();
        assert_eq!(home.state().await.unwrap().entries["mem_2"].text, "token [REDACTED]");
        let events = orrery_js::json::stringify(&home.read().await.unwrap());
        assert!(!events.contains("text of mem_1"), "{events}");
    });
}

#[test]
#[cfg(unix)]
fn is_closed_to_everyone_but_its_owner_and_refuses_a_home_that_is_not() {
    let root = TempDir::new();
    let home = root.join(USER_MEMORY_HOME);
    local(async {
        append(&open(&home).await, added("mem_1", json!({}))).await;
        for path in ["", "/identity", "/identity/id", "/identity/owner", "/.initialized"] {
            let info = fs::lstat(format!("{home}{path}")).unwrap();
            assert_eq!(info.mode & 0o077, 0, "{path}");
        }
        fs::chmod(&home, 0o755).unwrap();
        assert_invalid(open_as(&home, "casey").await);
        fs::chmod(&home, 0o700).unwrap();
        fs::chmod(format!("{home}/identity/owner"), 0o644).unwrap();
        assert_invalid(open_as(&home, "casey").await);
    });
}

/// A recording stand-in for the native boundary of Windows. What Windows itself assigns and refuses is
/// proven natively by .github/workflows/windows-user-memory-home.yml.
#[derive(Default)]
struct StandIn {
    calls: RefCell<Vec<String>>,
    /// The path it says is not private.
    refuses: Option<String>,
}

impl StandIn {
    fn refusing(path: &str) -> Rc<Self> {
        Rc::new(StandIn {
            refuses: Some(path.to_owned()),
            ..StandIn::default()
        })
    }

    fn answer(&self, call: &str, path: &str) -> Result<bool> {
        self.calls.borrow_mut().push(format!("{call} {path}"));
        Ok(self.refuses.as_deref() != Some(path))
    }
}

#[async_trait::async_trait(?Send)]
impl PrivateCopyBackend for StandIn {
    async fn mkdir(&self, path: &str) -> Result<()> {
        self.calls.borrow_mut().push(format!("mkdir {path}"));
        PosixPrivateCopy.mkdir(path).await // create-only, as the boundary is
    }

    async fn private_root(&self, path: &str) -> Result<bool> {
        self.answer("root", path)
    }

    async fn private_entry(&self, path: &str, kind: EntryKind) -> Result<bool> {
        self.answer(kind.as_str(), path)
    }
}

async fn open_on_windows(dir: &str, privacy: Option<Rc<StandIn>>) -> Result<UserMemoryHome> {
    let options = UserMemoryHomeOptions {
        platform: Some("win32"),
        privacy: privacy.map(|privacy| privacy as _),
        ..UserMemoryHomeOptions::default()
    };
    open_user_memory_home(dir, "casey", options).await
}

#[test]
fn refuses_to_open_a_windows_home_without_the_boundary_creating_nothing() {
    let root = TempDir::new();
    local(async {
        assert_reason(open_on_windows(&root.join(USER_MEMORY_HOME), None).await, "unverified");
    });
    assert_eq!(names_in(root.path()), Vec::<String>::new());
}

#[test]
fn creates_every_home_directory_through_the_boundary_and_checks_each_part_on_every_open() {
    let root = TempDir::new();
    let home = node_path::join(&[root.path(), "Local", USER_MEMORY_HOME]);
    let at = |parts: &[&str]| node_path::join(&[&[&*home], parts].concat());
    local(async {
        let privacy = Rc::new(StandIn::default());
        let opened = open_on_windows(&home, Some(privacy.clone())).await.unwrap();
        append(&opened, added("mem_1", json!({}))).await;
        let made: Vec<_> = privacy.calls.take();
        let made: Vec<_> = made.into_iter().filter(|call| call.starts_with("mkdir")).collect();
        assert_eq!(made, [format!("mkdir {home}"), format!("mkdir {}", at(&["identity"]))]);
        let again = open_on_windows(&home, Some(privacy.clone())).await.unwrap();
        assert_eq!(again.id(), opened.id());
        let checked = [
            format!("root {home}"),
            format!("file {}", at(&[".initialized"])),
            format!("dir {}", at(&["identity"])),
            format!("file {}", at(&["identity", "owner"])),
            format!("file {}", at(&["identity", "id"])),
        ];
        assert_eq!(privacy.calls.take(), checked);
        // Any part that the boundary says is not private is refused.
        for part in checked {
            let (_, path) = part.split_once(' ').unwrap();
            assert_invalid(open_on_windows(&home, Some(StandIn::refusing(path))).await);
        }
    });
}

#[test]
fn adopts_nothing() {
    let root = TempDir::new();
    let home = root.join(USER_MEMORY_HOME);
    fs::mkdir(&home).unwrap();
    // An existing directory is checked, never created over.
    let privacy = StandIn::refusing(&home);
    assert_invalid(local(open_on_windows(&home, Some(privacy.clone()))));
    assert_eq!(privacy.calls.take(), [format!("root {home}")]);
}

fn backup(file: &str) -> UserMemoryHomeBackup {
    UserMemoryHomeBackup::parse(&orrery_js::json::parse(&read(file)).unwrap()).unwrap()
}

// No home is made private on Windows here: `open_on_windows` below has a stand-in for what does it.
#[cfg(unix)]
#[test]
fn backs_up_owner_identity_and_journal_owner_only_and_never_over_a_file() {
    let root = TempDir::new();
    let file = root.join("home.backup");
    local(async {
        let home = open(&root.join(USER_MEMORY_HOME)).await;
        append(&home, added("mem_1", json!({}))).await;
        append(&home, added("mem_2", json!({ "text": "kept" }))).await;
        append(&home, forgotten("mem_1")).await;
        home.purge("mem_1").await.unwrap();
        home.backup(&file).await.unwrap();
        if cfg!(unix) {
            assert_eq!(fs::lstat(&file).unwrap().mode & 0o077, 0);
        }
        let before = read(&file);
        assert!(!before.contains("text of mem_1"), "{before}");
        let kept = backup(&file);
        assert_eq!((&*kept.id, &*kept.owner), (home.id(), "casey"));
        assert_eq!(kept.events, home.read().await.unwrap());
        // A later purge of the live home does not reach the backup taken before it.
        append(&home, forgotten("mem_2")).await;
        home.purge("mem_2").await.unwrap();
        assert!(home.backup(&file).await.unwrap_err().is_errno("EEXIST"));
        assert_eq!(read(&file), before);
        assert_invalid(home.backup("relative.backup").await);
    });
}

// No home is made private on Windows here: `open_on_windows` below has a stand-in for what does it.
#[cfg(unix)]
#[test]
fn takes_a_backup_no_concurrent_append_lands_halfway_through() {
    let root = TempDir::new();
    let dir = root.join(USER_MEMORY_HOME);
    let files: Vec<_> = (0..4).map(|n| root.join(&format!("b{n}.backup"))).collect();
    local(async {
        let (home, other) = (open(&dir).await, open(&dir).await);
        let appends =
            (0..8).map(|n| other.append(added(&format!("mem_{n}"), json!({})), MemoryAppendOptions::default()));
        let backups = files.iter().map(|file| home.backup(file));
        let (appended, backed_up) = futures_util::future::join(try_join_all(appends), try_join_all(backups)).await;
        appended.unwrap();
        backed_up.unwrap();
    });
    for file in &files {
        let events = backup(file).events;
        assert!(
            events.iter().map(|event| event.seq).eq(0..events.len() as i64),
            "{events:?}"
        );
    }
}
