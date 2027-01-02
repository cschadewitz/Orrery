//! `packages/daemon/test/auth-credentials.test.ts`: the credential lifecycle - issue, verify, expire,
//! rotate, revoke - on disk the way the daemon and a CLI beside it share it, and the local bootstrap
//! path a same-user client uses. Its writer in another process is `auth-credential-writer.ts`.

use std::cell::Cell;
use std::fs;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use orrery_auth::audit::{AuditEvent, AuditOutcome, AuditRecord, AuditSink as _, AuditTransport, FileAuditSink};
use orrery_auth::bootstrap::{LOCAL_OWNER, bootstrap_local_owner, open_auth_directory, read_local_token};
use orrery_auth::credentials::{
    CredentialError, CredentialFailure, CredentialInfo, CredentialRecord, CredentialRefusal, CredentialStore, Expiry,
    HeldCredentials, IssueOptions, Issued, new_credential_id, parse_token, write_private_file,
};
use orrery_auth::devices::DeviceRegistry;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::PresetName;
use orrery_base::{Clock, FakeClock, Json, OrreryError, Result, SystemClock, iso_from_ms, json};
use orrery_js::json::{from_value, parse, stringify, stringify_indent, to_value};
use orrery_sys::file_lock::{FileLockOptions, with_file_lock};
use pretty_assertions::{assert_eq, assert_ne};
use tempfile::TempDir;

use crate::support::run;

const DAY_MS: i64 = 86_400_000;

/// The mode's nine permission bits are these. Windows has none.
#[track_caller]
fn assert_mode(path: &Path, expected: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(format!("{mode:o}"), format!("{expected:o}"), "{}", path.display());
    }
    #[cfg(not(unix))]
    let _ = (path, expected);
}

fn dir() -> TempDir {
    tempfile::Builder::new().prefix("orrery-auth-").tempdir().unwrap()
}

fn of(principal: &str, preset: PresetName) -> IssueOptions {
    IssueOptions {
        principal: principal.to_owned(),
        preset: Some(preset),
        ..IssueOptions::default()
    }
}

/// Why the token is refused, and which credential it named.
#[track_caller]
fn refused(store: &CredentialStore, token: &str) -> CredentialRefusal {
    store.authenticate(token).unwrap_err()
}

#[track_caller]
fn assert_credential_error(error: &OrreryError) {
    assert!(error.downcast_ref::<CredentialError>().is_some(), "{error:?}");
}

fn live(store: &CredentialStore) -> Vec<CredentialInfo> {
    let mut held = store.list();
    held.retain(|credential| credential.revoked_at.is_none());
    held
}

// ------------------------------------------------------------ a writer in another process

const WRITER: &str = "auth_credentials::a_writer_in_another_process";
const WRITER_ARGS: &str = "ORRERY_CREDENTIAL_WRITER";
const NO_FILE: &str = "";
/// Before each thing the writer says, on its standard error.
const SAYS: &str = "credential-writer: ";

/// Holds the transaction that first asks it the time until `release` is there. `create` asks only
/// after the transaction has read the file again.
struct Barrier {
    release: PathBuf,
    paused: Cell<bool>,
}

impl Clock for Barrier {
    fn now(&self) -> i64 {
        if !self.paused.replace(true) {
            eprintln!("{SAYS}snapshot");
            let started = Instant::now();
            while !self.release.exists() {
                assert!(started.elapsed() < Duration::from_secs(10), "writer barrier timed out");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        SystemClock.now()
    }
}

/// `auth-credential-writer.ts`: what [`Writer`] starts. Nothing to do in the test run itself.
#[test]
fn a_writer_in_another_process() {
    let Ok(given) = std::env::var(WRITER_ARGS) else { return };
    let given: Vec<String> = from_value(parse(&given).unwrap()).unwrap();
    let [file, operation, id, release, token_file] = given.try_into().unwrap();
    let clock: Rc<dyn Clock> = if release.is_empty() {
        Rc::new(SystemClock)
    } else {
        Rc::new(Barrier {
            release: release.into(),
            paused: Cell::new(false),
        })
    };
    let store = CredentialStore::with(Some(file.into()), clock).unwrap();
    eprintln!("{SAYS}attempt");
    run(async {
        match operation.as_str() {
            "revoke" => drop(store.revoke(&id).await.unwrap()),
            "rotate" => drop(store.rotate(&id, Expiry::default()).await.unwrap()),
            // What `bootstrap_local_owner` issues, without an auth directory around it.
            "bootstrap" => {
                let owner = of(LOCAL_OWNER, PresetName::Owner);
                store.bootstrap(owner, Path::new(&token_file)).await.unwrap();
            }
            _ => drop(store.issue(of("writer", PresetName::Client)).await.unwrap()),
        }
    });
    eprintln!("{SAYS}done");
}

struct Writer {
    child: Child,
    said: Receiver<String>,
    heard: Vec<String>,
}

impl Writer {
    /// With an empty path for a `release` it does not wait for, or a token file it does not write.
    fn start(file: &Path, operation: &str, id: &str, release: &Path, token_file: &Path) -> Writer {
        let [file, release, token_file] = [file, release, token_file].map(|path| path.to_str().unwrap());
        let given = json!([file, operation, id, release, token_file]);
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", WRITER, "--nocapture"])
            .env(WRITER_ARGS, orrery_js::json::stringify(&given))
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stderr = BufReader::new(child.stderr.take().unwrap());
        let (tell, said) = channel();
        std::thread::spawn(move || {
            for line in stderr.lines().map_while(std::io::Result::ok) {
                let _ = tell.send(line);
            }
        });
        let heard = Vec::new();
        Writer { child, said, heard }
    }

    fn has_said(&mut self, kind: &str) -> bool {
        self.heard.extend(self.said.try_iter());
        self.heard.iter().any(|line| line.strip_prefix(SAYS) == Some(kind))
    }

    fn wait(&mut self, kind: &str) {
        while !self.has_said(kind) {
            match self.said.recv_timeout(Duration::from_secs(20)) {
                Ok(line) => self.heard.push(line),
                Err(_) => panic!("the writer never said {kind}: {:#?}", self.heard),
            }
        }
    }

    fn succeeds(&mut self) {
        let status = self.child.wait().unwrap();
        self.heard.extend(self.said.iter());
        assert!(status.success(), "{status}: {:#?}", self.heard);
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ------------------------------------------------------------ CredentialStore

#[test]
fn keeps_only_a_hash_of_the_secret_owner_readable() {
    run(async {
        let dir = dir();
        let file = dir.path().join("credentials.json");
        let store = CredentialStore::open(&file).unwrap();
        let options = IssueOptions {
            label: Some("nightly bot".to_owned()),
            ..of("ci", PresetName::Client)
        };
        let Issued { token, credential } = store.issue(options).await.unwrap();
        let secret = parse_token(&token).unwrap().secret;
        let text = fs::read_to_string(&file).unwrap();
        assert!(!text.contains(secret));
        assert!(text.contains(&credential.id));
        assert_mode(&file, 0o600);
        assert_eq!(to_value(&store.list()[0]).get("secretSha256"), None);
        let principal = store.authenticate(&token).unwrap();
        assert_eq!(principal.id, "ci");
        assert_eq!(principal.credential_id, Some(credential.id));
    });
}

#[test]
fn classifies_each_failure_for_the_audit_log() {
    run(async {
        let clock = FakeClock::at(1_000_000);
        let store = CredentialStore::with(None, Rc::new(clock.clone())).unwrap();
        let options = IssueOptions {
            ttl_ms: Some(1000),
            ..of("a", PresetName::Viewer)
        };
        let live = store.issue(options).await.unwrap();
        let id = parse_token(&live.token).unwrap().id;
        let of_id = |reason, id: &str| CredentialRefusal {
            reason,
            credential_id: Some(id.to_owned()),
        };
        assert_eq!(
            refused(&store, "orca1.short"),
            CredentialRefusal {
                reason: CredentialFailure::Malformed,
                credential_id: None
            }
        );
        let (no_id, no_secret) = ("z".repeat(12), "z".repeat(43));
        assert_eq!(
            refused(&store, &format!("orca1.{no_id}.{no_secret}")),
            of_id(CredentialFailure::Unknown, &no_id)
        );
        assert_eq!(
            refused(&store, &format!("orca1.{id}.{no_secret}")),
            of_id(CredentialFailure::Mismatch, id)
        );
        clock.advance(2000);
        assert_eq!(refused(&store, &live.token), of_id(CredentialFailure::Expired, id));
        let other = store.issue(of("b", PresetName::Viewer)).await.unwrap();
        assert!(store.revoke(&other.credential.id).await.unwrap());
        assert_eq!(
            refused(&store, &other.token),
            of_id(CredentialFailure::Revoked, &other.credential.id)
        );
        assert!(!store.revoke(&other.credential.id).await.unwrap());
    });
}

/// `Date.toISOString` writes any time it has, and throws for one it has not. An expiry that were
/// stored as no date at all would never come.
#[test]
fn an_expiry_past_the_year_9999_still_comes_and_one_past_every_date_is_refused() {
    run(async {
        const YEAR_10000: i64 = 253_402_300_800_000;
        let clock = FakeClock::at(YEAR_10000 - 1);
        let store = CredentialStore::with(None, Rc::new(clock.clone())).unwrap();
        let until = |expires_at, ttl_ms| IssueOptions {
            expires_at,
            ttl_ms,
            ..of("a", PresetName::Viewer)
        };
        let issued = store.issue(until(Some(YEAR_10000), None)).await.unwrap();
        let written = issued.credential.expires_at.as_deref();
        assert_eq!(written, Some("+010000-01-01T00:00:00.000Z"));
        assert!(store.authenticate(&issued.token).is_ok());
        clock.advance(1);
        assert_eq!(refused(&store, &issued.token).reason, CredentialFailure::Expired);
        for never in [
            until(Some(orrery_js::date::MAX_TIME + 1), None),
            until(None, Some(orrery_js::date::MAX_TIME)),
            until(None, Some(i64::MAX)),
        ] {
            let error = store.issue(never).await.unwrap_err();
            assert_eq!(error.message(), "Invalid time value");
        }
        assert_eq!(store.list().len(), 1);
    });
}

/// `revokedAt` is read by its truth everywhere, so a record that authenticates can also be revoked.
#[test]
fn an_empty_revocation_is_none_for_every_reader() {
    run(async {
        let dir = dir();
        let file = dir.path().join("credentials.json");
        let store = CredentialStore::open(&file).unwrap();
        let first = store.issue(of("a", PresetName::Viewer)).await.unwrap();
        edit(&file, &first.credential.id, |r| r.revoked_at = Some(String::new()));
        assert!(store.authenticate(&first.token).is_ok());
        let rotated = store.rotate(&first.credential.id, Expiry::default()).await.unwrap();
        assert_eq!(refused(&store, &first.token).reason, CredentialFailure::Revoked);
        edit(&file, &rotated.credential.id, |r| r.revoked_at = Some(String::new()));
        assert!(store.revoke(&rotated.credential.id).await.unwrap());
        assert_eq!(refused(&store, &rotated.token).reason, CredentialFailure::Revoked);
    });
}

#[test]
fn sees_another_processs_revocation_and_rotation_without_a_restart() {
    run(async {
        let dir = dir();
        let file = dir.path().join("credentials.json");
        let daemon = CredentialStore::open(&file).unwrap();
        let cli = || CredentialStore::open(&file).unwrap();
        let issued = cli().issue(of("ci", PresetName::Client)).await.unwrap();
        assert!(daemon.authenticate(&issued.token).is_ok());
        let rotated = cli().rotate(&issued.credential.id, Expiry::default()).await.unwrap();
        assert_eq!(refused(&daemon, &issued.token).reason, CredentialFailure::Revoked);
        assert_eq!(daemon.authenticate(&rotated.token).unwrap().id, "ci");
        assert!(daemon.current(&rotated.credential.id).is_ok());
    });
}

fn serializes_a_paused_snapshot_with_another_processs_revocation(operation: &str) {
    run(async {
        let dir = dir();
        let file = dir.path().join("credentials.json");
        let store = CredentialStore::open(&file).unwrap();
        let old = store.issue(of("old", PresetName::Client)).await.unwrap();
        let rotate = store.issue(of("rotate", PresetName::Client)).await.unwrap();
        let release = dir.path().join("release");
        let token_file = dir.path().join("local.token");
        let mut b = Writer::start(&file, operation, &rotate.credential.id, &release, &token_file);
        b.wait("snapshot");
        let mut a = Writer::start(&file, "revoke", &old.credential.id, NO_FILE.as_ref(), NO_FILE.as_ref());
        a.wait("attempt");
        // B owns the lock; A must remain pending until B publishes and releases it.
        std::thread::sleep(Duration::from_millis(100));
        assert!(!a.has_said("done"));
        fs::write(&release, "go").unwrap();
        b.succeeds();
        a.succeeds();
        assert_eq!(refused(&store, &old.token).reason, CredentialFailure::Revoked);
        if operation == "rotate" {
            assert_eq!(refused(&store, &rotate.token).reason, CredentialFailure::Revoked);
        }
        if operation == "bootstrap" {
            let token = read_local_token(&token_file).unwrap();
            assert!(store.authenticate(&token).is_ok());
        }
        assert_eq!(live(&store).len(), if operation == "rotate" { 1 } else { 2 });
    });
}

#[test]
fn serializes_a_paused_issue_snapshot_with_another_processs_revocation() {
    serializes_a_paused_snapshot_with_another_processs_revocation("issue");
}

#[test]
fn serializes_a_paused_rotate_snapshot_with_another_processs_revocation() {
    serializes_a_paused_snapshot_with_another_processs_revocation("rotate");
}

#[test]
fn serializes_a_paused_bootstrap_snapshot_with_another_processs_revocation() {
    serializes_a_paused_snapshot_with_another_processs_revocation("bootstrap");
}

#[test]
fn serializes_competing_bootstraps_including_publication_of_the_matching_token() {
    let dir = dir();
    let file = dir.path().join("credentials.json");
    let token_file = dir.path().join("local.token");
    let release = dir.path().join("release");
    let mut first = Writer::start(&file, "bootstrap", "", &release, &token_file);
    first.wait("snapshot");
    let mut second = Writer::start(&file, "bootstrap", "", NO_FILE.as_ref(), &token_file);
    second.wait("attempt");
    fs::write(&release, "go").unwrap();
    first.succeeds();
    second.succeeds();
    let store = CredentialStore::open(&file).unwrap();
    let bootstrapped = live(&store).into_iter().filter(|c| c.bootstrap.is_some());
    assert_eq!(bootstrapped.count(), 1);
    assert!(store.authenticate(&read_local_token(&token_file).unwrap()).is_ok());
}

#[test]
fn fails_closed_on_a_damaged_file_and_refuses_to_start_on_one() {
    run(async {
        let dir = dir();
        let file = dir.path().join("credentials.json");
        let store = CredentialStore::open(&file).unwrap();
        let token = store.issue(of("ci", PresetName::Client)).await.unwrap().token;
        fs::write(&file, "{ not json").unwrap();
        assert_eq!(refused(&store, &token).reason, CredentialFailure::Unavailable);
        assert_credential_error(&CredentialStore::open(&file).err().unwrap());
    });
}

/// serde reads a list as an object's fields in their order. Zod does not, and so a list opens no store and
/// grants nothing.
#[test]
fn takes_no_list_for_an_object_in_the_files_that_say_who_may_do_what() {
    let dir = dir();
    let file = dir.path().join("file.json");
    let digest = "a".repeat(64);
    let record = json!({
        "id": "AAAAAAAAAAAA",
        "principal": "ci",
        "secretSha256": digest,
        "permissions": ["runs.read"],
        "scope": { "workflows": "*", "runs": "all" },
        "createdAt": "2026-12-25T00:00:00.000Z",
    });
    let mut listed = record.clone();
    listed["scope"] = json!(["*", "all"]);
    let credentials = |text: &Json| {
        fs::write(&file, stringify(text)).unwrap();
        CredentialStore::open(&file).map(drop)
    };
    credentials(&json!({ "version": 1, "credentials": [record] })).unwrap();
    let refused = credentials(&json!({ "version": 1, "credentials": [listed] })).unwrap_err();
    assert_credential_error(&refused);
    assert!(
        refused.message().starts_with(&format!(
            "the credentials file {} is not valid: [\n  {{\n",
            file.display()
        )),
        "{}",
        refused.message()
    );
    credentials(&json!([1, []])).unwrap_err();

    fs::write(&file, "[1,[],[]]").unwrap();
    DeviceRegistry::open(&file).err().unwrap();
    fs::write(&file, "[1,{}]").unwrap();
    let ownership = OwnershipStore::open(&file);
    ownership.and_then(|ownership| ownership.owner("run")).unwrap_err();
}

// ------------------------------------------------------------ issue's guard

/// Rewrite one record in the file directly, as a writer holding the lock would.
fn edit(file: &Path, id: &str, change: impl Fn(&mut CredentialRecord)) {
    let mut parsed = parse(&fs::read_to_string(file).unwrap()).unwrap();
    let mut records: Vec<CredentialRecord> = from_value(parsed["credentials"].take()).unwrap();
    records.iter_mut().filter(|record| record.id == id).for_each(change);
    parsed["credentials"] = to_value(&records);
    write_private_file(file, &stringify_indent(&parsed, 2)).unwrap();
}

/// A guard that requires `id` to be live, and ends the issued credential no later than it.
fn within(id: &str) -> impl FnOnce(&HeldCredentials<'_>, IssueOptions) -> Result<IssueOptions> + use<> {
    let id = id.to_owned();
    move |held, opts| {
        let issuer = held.current(&id).map_err(|refusal| {
            let reason = refusal.reason.as_str();
            OrreryError::foreign(CredentialError(format!("issuer {reason}")))
        })?;
        let end = issuer.expires_at.map(|end| orrery_js::date::parse(&end).unwrap());
        Ok(match end {
            Some(end) if opts.expires_at.is_none_or(|asked| end < asked) => IssueOptions {
                expires_at: Some(end),
                ..opts
            },
            _ => opts,
        })
    }
}

/// Holds the store's lock, starts the issue, which waits for the lock, and runs `meanwhile`: the
/// guard decides only after that.
async fn issue_behind_the_lock(
    store: &Rc<CredentialStore>,
    file: &Path,
    opts: IssueOptions,
    issuer: &str,
    meanwhile: impl FnOnce(),
) -> Result<Issued> {
    let lock = format!("{}.lock", file.to_str().unwrap());
    let options = FileLockOptions::default();
    let issuing = with_file_lock(lock, &options, async |_| {
        let (store, guard) = (store.clone(), within(issuer));
        let issuing = orrery_base::spawn(async move { store.issue_guarded(opts, guard).await });
        // Long enough for it to have found the lock taken.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!issuing.is_finished());
        meanwhile();
        Ok(issuing)
    });
    issuing.await.unwrap().await.unwrap()
}

#[test]
fn issues_guard_judges_the_file_as_reloaded_under_the_lock_refused_nothing_is_written() {
    run(async {
        let dir = dir();
        let file = dir.path().join("credentials.json");
        let store = Rc::new(CredentialStore::open(&file).unwrap());
        let issuer = store.issue(of("issuer", PresetName::Owner)).await.unwrap().credential;
        let before = fs::read_to_string(&file).unwrap();
        let mut edited = String::new();
        let minted = of("minted", PresetName::Viewer);
        let issuing = issue_behind_the_lock(&store, &file, minted, &issuer.id, || {
            edit(&file, &issuer.id, |r| r.revoked_at = Some(SystemClock.iso_now()));
            edited = fs::read_to_string(&file).unwrap();
        });
        assert_eq!(issuing.await.unwrap_err().message(), "issuer revoked");
        assert_ne!(edited, before);
        assert_eq!(fs::read_to_string(&file).unwrap(), edited);
        let held: Vec<_> = store.list().into_iter().map(|c| c.principal).collect();
        assert_eq!(held, ["issuer"]);
    });
}

#[test]
fn issues_guard_issues_with_the_options_it_returns_from_the_record_as_reloaded() {
    run(async {
        let dir = dir();
        let file = dir.path().join("credentials.json");
        let store = Rc::new(CredentialStore::open(&file).unwrap());
        let far = SystemClock.now() + 30 * DAY_MS;
        let near = SystemClock.now() + DAY_MS;
        let until_far = |principal, preset| IssueOptions {
            expires_at: Some(far),
            ..of(principal, preset)
        };
        let issuer = store
            .issue(until_far("issuer", PresetName::Owner))
            .await
            .unwrap()
            .credential;
        let minted = until_far("minted", PresetName::Viewer);
        let issuing = issue_behind_the_lock(&store, &file, minted, &issuer.id, || {
            // Shortened while the issue waits: the issued credential ends with it.
            edit(&file, &issuer.id, |r| r.expires_at = Some(iso_from_ms(near)));
        });
        let credential = issuing.await.unwrap().credential;
        assert_eq!(credential.expires_at, Some(iso_from_ms(near)));
        let reread = CredentialStore::open(&file).unwrap().list();
        let reread = reread.into_iter().find(|c| c.principal == "minted").unwrap();
        assert_eq!(reread.expires_at, Some(iso_from_ms(near)));
    });
}

#[test]
fn issues_guard_refuses_in_memory_too_writing_nothing() {
    run(async {
        let store = CredentialStore::in_memory().unwrap();
        let refuse = |_: &HeldCredentials<'_>, _| Err(OrreryError::foreign(CredentialError("no".to_owned())));
        let refused = store.issue_guarded(of("minted", PresetName::Viewer), refuse).await;
        assert_eq!(refused.unwrap_err().message(), "no");
        assert_eq!(store.list(), []);
    });
}

#[test]
fn issues_ids_that_never_start_with_a_dash_so_they_work_as_command_line_arguments() {
    let whole = orrery_js::regexp!(r"^[A-Za-z0-9_][A-Za-z0-9_-]{11}$");
    // One draw in 64 starts with `-`; 4,000 draws all but guarantee the old generator would show one.
    for _ in 0..4_000 {
        let id = new_credential_id().unwrap();
        assert!(whole.test(&id), "{id}");
    }
}

#[test]
fn refuses_a_principal_name_it_could_not_log_safely() {
    run(async {
        let store = CredentialStore::in_memory().unwrap();
        let refused = store.issue(of("a b\n", PresetName::Viewer)).await;
        assert_credential_error(&refused.unwrap_err());
    });
}

// ------------------------------------------------------------ the local bootstrap

#[test]
fn writes_one_live_owner_token_for_same_user_clients_and_rotates_it_on_every_start() {
    run(async {
        let dir = dir();
        let auth = dir.path().join("auth");
        let first = open_auth_directory(&auth).unwrap();
        bootstrap_local_owner(&first).await.unwrap();
        let token = read_local_token(&first.token_file).unwrap();
        assert_mode(&first.token_file, 0o600);
        assert_mode(&auth, 0o700);
        assert_eq!(fs::read_to_string(auth.join(".gitignore")).unwrap(), "*\n");
        assert_eq!(first.credentials.authenticate(&token).unwrap().id, "local-owner");

        let second = open_auth_directory(&auth).unwrap();
        bootstrap_local_owner(&second).await.unwrap();
        assert_eq!(refused(&second.credentials, &token).reason, CredentialFailure::Revoked);
        let token = read_local_token(&second.token_file).unwrap();
        assert!(second.credentials.authenticate(&token).is_ok());
        let bootstrapped = live(&second.credentials).into_iter().filter(|c| c.bootstrap.is_some());
        assert_eq!(bootstrapped.count(), 1);
    });
}

#[test]
fn names_the_credential_that_took_a_replaced_ones_place_never_one_somebody_revoked() {
    run(async {
        let dir = dir();
        let auth = dir.path().join("auth");
        let opened = open_auth_directory(&auth).unwrap();
        let held = &opened.credentials;
        let first = bootstrap_local_owner(&opened).await.unwrap();
        let viewer = IssueOptions {
            principal: "ci".to_owned(),
            preset: Some(PresetName::Viewer),
            ..IssueOptions::default()
        };
        let other = held.issue(viewer).await.unwrap().credential.id;
        let second = bootstrap_local_owner(&opened).await.unwrap();
        let third = bootstrap_local_owner(&open_auth_directory(&auth).unwrap())
            .await
            .unwrap();
        // Any number of starts later, and only an id: the old credential stays revoked.
        for id in [&first, &second, &third] {
            assert_eq!(held.carried_on(id), third);
        }
        assert_eq!(held.current(&first).unwrap_err().reason, CredentialFailure::Revoked);
        // Another credential stands for itself, rotated or not, and so does an id it does not hold.
        let rotated = held.rotate(&other, Expiry::default()).await.unwrap().credential.id;
        for id in [&*other, &*rotated, "unknown-id-0"] {
            assert_eq!(held.carried_on(id), id);
        }
        // Revoked on purpose, or rotated by hand, it ends the line: the next start takes no one's place.
        assert!(held.revoke(&third).await.unwrap());
        let fourth = bootstrap_local_owner(&opened).await.unwrap();
        assert_eq!(held.carried_on(&first), third);
        assert!(held.current(&held.carried_on(&first)).is_err());
        held.rotate(&fourth, Expiry::default()).await.unwrap();
        bootstrap_local_owner(&opened).await.unwrap();
        assert_eq!(held.carried_on(&fourth), fourth);
    });
}

#[test]
fn carries_nothing_on_from_a_replaced_credential_that_somebody_revokes_by_name() {
    run(async {
        let dir = dir();
        let auth = dir.path().join("auth");
        let opened = open_auth_directory(&auth).unwrap();
        let held = &opened.credentials;
        let start = async || bootstrap_local_owner(&opened).await.unwrap();
        let [first, second, third] = [start().await, start().await, start().await];
        let revoked_at = || held.list().into_iter().find(|c| c.id == first).unwrap().revoked_at;
        let before = revoked_at();
        assert!(held.revoke(&first).await.unwrap());
        assert_eq!(held.carried_on(&first), first);
        assert_eq!(revoked_at(), before);
        // What was granted under the ones after it, and the one in use, are as they were.
        assert_eq!(held.carried_on(&second), third);
        assert!(held.current(&third).is_ok());
        // There is nothing left to revoke, and another process reads the same.
        assert!(!held.revoke(&first).await.unwrap());
        let other = open_auth_directory(&auth).unwrap();
        assert_eq!(other.credentials.carried_on(&first), first);
        let fourth = start().await;
        let now = [&first, &second, &third].map(|id| held.carried_on(id));
        assert_eq!(now, [&*first, &*fourth, &*fourth]);
    });
}

#[test]
fn reads_nothing_from_a_file_that_does_not_hold_a_token() {
    let dir = dir();
    let file = dir.path().join("token");
    assert_eq!(read_local_token(&file), None);
    fs::write(&file, "hello\n").unwrap();
    assert_eq!(read_local_token(&file), None);
}

fn denied() -> AuditRecord {
    let (event, outcome) = (AuditEvent::AuthnDenied, AuditOutcome::Denied);
    AuditRecord {
        reason: Some("missing".to_owned()),
        ..AuditRecord::new("t".to_owned(), event, AuditTransport::Http, outcome)
    }
}

#[test]
fn creates_an_owner_only_audit_log_up_front() {
    run(async {
        let dir = dir();
        let file = dir.path().join("audit.jsonl");
        let sink = FileAuditSink::new(&file).unwrap();
        assert_mode(&file, 0o600);
        sink.record(denied());
        sink.flush().await;
        assert_mode(&file, 0o600);
        let text = fs::read_to_string(&file).unwrap();
        assert_eq!(parse(text.trim()).unwrap()["reason"], json!("missing"));
    });
}

/// `FileAuditSink`'s `chmodSync`: a log an earlier version or a copy left open to others.
#[cfg(unix)]
#[test]
fn makes_an_audit_log_that_was_there_already_owner_only() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = dir();
    let file = dir.path().join("audit.jsonl");
    fs::write(&file, "{}\n").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    FileAuditSink::new(&file).unwrap();
    assert_mode(&file, 0o600);
    assert_eq!(fs::read_to_string(&file).unwrap(), "{}\n");
}
