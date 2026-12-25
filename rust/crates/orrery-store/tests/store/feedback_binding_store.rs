//! Feedback trigger bindings (#449; experimental `feedback-triggers`, #1852): one binding per
//! repository per workspace, revisioned, durable, failing closed on a damaged file.

use futures_util::future::join;
use orrery_base::{ErrorCode, OrreryError, json};
use orrery_js::json as js;
use orrery_model::{FeedbackBinding, FeedbackBindingReviewers, FeedbackBindingState, FeedbackLimits, FeedbackProvider};
use orrery_store::{FEEDBACK_BINDINGS_FILE, FileFeedbackBindingStore};
use pretty_assertions::assert_eq;

use crate::refusal::assert_refused;
use crate::support::{TempDir, names_in, read, write};

const ID: &str = "fb-0000000000000001";

fn binding() -> FeedbackBinding {
    FeedbackBinding::new(
        ID.to_owned(),
        1,
        FeedbackProvider::Github,
        7001,
        "acme/widgets".to_owned(),
        "ws_1".to_owned(),
        FeedbackBindingState::Enrolling,
        vec![FeedbackBindingReviewers {
            id: 5001,
            login: "reviewer-a".to_owned(),
        }],
        6001,
        "gh-read".to_owned(),
        "gh-write".to_owned(),
        "address-feedback".to_owned(),
        "codex".to_owned(),
        vec![vec!["pnpm".to_owned(), "test".to_owned()]],
        format!("sha256:{}", "d".repeat(64)),
        FeedbackLimits {
            runs_per_repository: 2,
            batches_per_pr_per_day: 6,
            rounds: 3,
        },
    )
}

fn with_id(id: &str) -> FeedbackBinding {
    FeedbackBinding {
        binding_id: id.to_owned(),
        ..binding()
    }
}

/// A store on a new directory, and the directory.
fn open() -> (FileFeedbackBindingStore, TempDir) {
    let dir = TempDir::new();
    (FileFeedbackBindingStore::for_config_dir(dir.path()), dir)
}

async fn opened() -> (FileFeedbackBindingStore, TempDir) {
    let (store, dir) = open();
    store.create(binding()).await.unwrap();
    (store, dir)
}

#[tokio::test(flavor = "local")]
async fn creates_at_revision_1_and_reads_it_back_by_id_and_by_repository() {
    let (store, _dir) = open();
    assert_eq!(store.list().await.unwrap(), []);
    assert_eq!(store.create(binding()).await.unwrap(), binding());
    assert_eq!(store.get(ID).await.unwrap(), Some(binding()));
    assert_eq!(store.for_repository("ws_1", 7001).await.unwrap(), Some(binding()));
    assert_eq!(store.for_repository("ws_2", 7001).await.unwrap(), None);
}

#[tokio::test(flavor = "local")]
async fn holds_one_binding_per_repository_per_workspace_and_one_per_id() {
    let (store, _dir) = opened().await;
    let refused = store.create(with_id("fb-0000000000000002")).await;
    let error = assert_refused(refused, ErrorCode::ConfigInvalid, json!({}));
    assert_eq!(
        error.message(),
        "repository 7001 is already enrolled in this workspace as fb-0000000000000001; one binding per repository"
    );
    let same_id = FeedbackBinding {
        repository_id: 7002,
        ..binding()
    };
    assert_refused(store.create(same_id).await, ErrorCode::ConfigInvalid, json!({}));
    // The same repository in another workspace is another binding.
    let elsewhere = FeedbackBinding {
        workspace_id: "ws_2".to_owned(),
        ..with_id("fb-0000000000000003")
    };
    store.create(elsewhere.clone()).await.unwrap();
    assert_eq!(store.list().await.unwrap(), [binding(), elsewhere]);
}

#[tokio::test(flavor = "local")]
async fn refuses_a_new_binding_that_is_not_at_revision_1() {
    let second = FeedbackBinding {
        revision: 2,
        ..binding()
    };
    let (store, _dir) = open();
    assert_refused(store.create(second).await, ErrorCode::ConfigInvalid, json!({}));
}

#[tokio::test(flavor = "local")]
async fn updates_by_compare_and_swap_on_the_revision() {
    let (store, _dir) = opened().await;
    let expected = FeedbackBinding {
        revision: 2,
        source_secret: "gh-read-2".to_owned(),
        ..binding()
    };
    let change = |current| FeedbackBinding {
        source_secret: "gh-read-2".to_owned(),
        ..current
    };
    assert_eq!(store.update(ID, 1, change).await.unwrap(), expected);
    let refused = store.update(ID, 1, |current| current).await;
    let details = json!({ "bindingId": ID, "revision": 2 });
    assert_refused(refused, ErrorCode::RevisionStale, details);
    assert_eq!(store.get(ID).await.unwrap(), Some(expected));
}

#[tokio::test(flavor = "local")]
async fn writes_nothing_when_the_change_refuses_the_binding() {
    let (store, _dir) = opened().await;
    let written = std::fs::read(store.file()).unwrap();
    let refused = |current: FeedbackBinding| Err(OrreryError::plain(format!("not at {}", current.revision)));
    let error = store.try_update(ID, 1, refused).await.unwrap_err();
    assert_eq!(error.message(), "not at 1");
    assert_eq!(std::fs::read(store.file()).unwrap(), written);
    let revised = store.update(ID, 1, |current| current).await.unwrap();
    assert_eq!(revised.revision, 2);
}

#[tokio::test(flavor = "local")]
async fn never_lets_a_change_alter_the_bindings_identity_or_break_its_schema() {
    let (store, _dir) = opened().await;
    let changes: [(&str, fn(&mut FeedbackBinding)); 3] = [
        ("repositoryId", |b| b.repository_id = 7002),
        ("workspaceId", |b| b.workspace_id = "ws_2".to_owned()),
        ("bindingId", |b| b.binding_id = "fb-x".to_owned()),
    ];
    for (key, change) in changes {
        let changed = move |mut current| {
            change(&mut current);
            current
        };
        let refused = store.update(ID, 1, changed).await;
        let error = assert_refused(refused, ErrorCode::ConfigInvalid, json!({}));
        assert_eq!(
            error.message(),
            format!("a binding's {key} cannot change; unenroll and enroll again")
        );
    }
    // An enabled binding needs a baseline.
    let enabled = |current| FeedbackBinding {
        state: FeedbackBindingState::Enabled,
        ..current
    };
    assert!(store.update(ID, 1, enabled).await.is_err());
    // A command is named, and holds no NUL.
    for argv in [vec![], vec![String::new()], vec!["pnpm".to_owned(), "a\0b".to_owned()]] {
        let verify = move |current| FeedbackBinding {
            verify: vec![argv],
            ..current
        };
        assert!(store.update(ID, 1, verify).await.is_err());
    }
    assert_eq!(store.get(ID).await.unwrap(), Some(binding()));
}

#[tokio::test(flavor = "local")]
async fn removes_at_the_expected_revision_only() {
    let (store, _dir) = opened().await;
    assert_refused(store.remove(ID, 2).await, ErrorCode::RevisionStale, json!({}));
    store.remove(ID, 1).await.unwrap();
    assert_eq!(store.list().await.unwrap(), []);
    let error = assert_refused(store.remove(ID, 1).await, ErrorCode::ConfigInvalid, json!({}));
    assert_eq!(error.message(), "no feedback binding fb-0000000000000001");
}

fn auth(dir: &TempDir) -> String {
    dir.join("auth")
}

fn file(dir: &TempDir) -> String {
    dir.join(&format!("auth/{FEEDBACK_BINDINGS_FILE}"))
}

#[tokio::test(flavor = "local")]
async fn writes_owner_only_in_the_auth_directory_beside_the_config() {
    let (_store, dir) = opened().await;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |path: String| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(file(&dir)), 0o600);
        assert_eq!(mode(auth(&dir)), 0o700);
    }
    // Byte for byte what the TypeScript store writes, for the CLI and the daemon share the file.
    let text = js::stringify_indent(&json!({ "version": 1, "bindings": [binding()] }), 2);
    assert_eq!(read(&file(&dir)), text + "\n");
    assert_eq!(names_in(&auth(&dir)), [FEEDBACK_BINDINGS_FILE]);
}

#[tokio::test(flavor = "local")]
async fn reads_without_writing_no_directory_no_file_no_lock() {
    let (store, dir) = open();
    assert_eq!(store.list().await.unwrap(), []);
    assert_eq!(store.get(ID).await.unwrap(), None);
    assert_eq!(names_in(dir.path()), [""; 0]);
}

#[tokio::test(flavor = "local")]
async fn fails_closed_on_a_damaged_file_for_reads_and_writes_alike() {
    let (store, dir) = open();
    std::fs::create_dir(auth(&dir)).unwrap();
    // An enabled binding needs a baseline.
    let enabled = FeedbackBinding {
        state: FeedbackBindingState::Enabled,
        ..binding()
    };
    let invalid = js::stringify(&json!({ "version": 1, "bindings": [enabled] }));
    for (text, because) in [
        ("{", "is not valid JSON"),
        (invalid.as_str(), "holds an invalid binding"),
        (r#"{"version":2,"bindings":[]}"#, "holds an invalid binding"),
    ] {
        write(&file(&dir), text);
        let error = assert_refused(store.list().await, ErrorCode::ConfigInvalid, json!({}));
        let expected = format!("the feedback bindings file {because}; every binding is refused until it is fixed");
        assert_eq!(error.message(), expected);
        let other = FeedbackBinding {
            repository_id: 9,
            ..with_id("fb-2")
        };
        assert_refused(store.create(other).await, ErrorCode::ConfigInvalid, json!({}));
        assert_eq!(read(&file(&dir)), text);
    }
}

#[tokio::test(flavor = "local")]
async fn lets_one_of_two_writers_at_the_same_revision_win_and_refuses_the_other() {
    let (a, dir) = opened().await;
    let b = FileFeedbackBindingStore::for_config_dir(dir.path());
    let secret = |name: &'static str| {
        move |current| FeedbackBinding {
            source_secret: name.to_owned(),
            ..current
        }
    };
    let (first, second) = join(a.update(ID, 1, secret("a")), b.update(ID, 1, secret("b"))).await;
    let (won, lost) = if first.is_ok() {
        (first, second)
    } else {
        (second, first)
    };
    assert_refused(lost, ErrorCode::RevisionStale, json!({}));
    let won = won.unwrap();
    assert_eq!(won.revision, 2);
    assert_eq!(a.get(ID).await.unwrap(), Some(won));
}
