//! The module by itself. What the execution store does with it is tested in orrery-store.

use std::path::Path;

use orrery_base::{JsonObject, ThrownKind};
use serde_json::json;

use super::*;
#[cfg(unix)]
use crate::fs::LinkKind;
use crate::fs::RmOptions;

const UNREADABLE: &str = "protected execution record or key is missing, invalid or unreadable";
const INVALID: &str = "protected execution record is missing or invalid";
const LIMIT: &str = "protected execution observation exceeds record limit";
const UNWRITTEN: &str = "protected execution record or key could not be written safely";
const SECRET: &str = "synthetic-protected-value";

struct Fixture {
    base: tempfile::TempDir,
    dir: String,
}

impl Fixture {
    fn empty() -> Self {
        let base = tempfile::tempdir().unwrap();
        let dir = join(&[base.path().to_str().unwrap(), "private-execution"]);
        Self { base, dir }
    }

    /// Two records.
    async fn new() -> Self {
        let fixture = Self::empty();
        for name in ["one.json", "two.json"] {
            let value = json!({ "name": name, "secret": SECRET });
            assert!(write_private_json(&fixture.dir, name, &value).await.unwrap());
        }
        fixture
    }

    fn path(&self, name: &str) -> String {
        join(&[&self.dir, name])
    }

    fn beside(&self, name: &str) -> String {
        join(&[self.base.path().to_str().unwrap(), name])
    }

    fn read_batch(&self) -> impl Future<Output = Result<usize>> {
        self.batch(async |records| Ok(records.len()))
    }

    async fn batch<T>(&self, validate: impl AsyncFnOnce(Vec<Value>) -> Result<T>) -> Result<T> {
        let names = ["one.json".to_owned(), "two.json".to_owned()];
        read_private_json_batch(&self.dir, &names, validate).await
    }
}

/// The error, which holds nothing but its fixed words.
#[track_caller]
fn refused<T>(result: Result<T>, message: &str) -> OrreryError {
    let Err(error) = result else {
        panic!("this must be refused: {message}")
    };
    assert!(error.is(ErrorCode::RunState));
    assert_eq!(error.message(), message);
    assert!(error.cause().is_none());
    assert!(error.attached::<&str>().is_none());
    assert!(!format!("{error:?}").contains(SECRET));
    let details = error.details().map(|details| Value::Object(details.clone()));
    let projected = message == UNREADABLE || message == INVALID;
    assert_eq!(details, projected.then(protected_diagnostic));
    error
}

fn flip(path: &str, at: usize) {
    let mut bytes = fs::read_file(path).unwrap();
    bytes[at] ^= 1;
    fs::write_file(path, bytes).unwrap();
}

fn copy_directory(from: &str, to: &str) {
    fs::mkdir_mode(to, 0o700).unwrap();
    for name in fs::readdir(from).unwrap() {
        fs::copy_file(join(&[from, &name]), join(&[to, &name]), true).unwrap();
    }
}

#[tokio::test]
async fn reads_what_typescript_wrote() {
    let fixture = Fixture::empty();
    fs::mkdir_mode(&fixture.dir, 0o700).unwrap();
    let key: Vec<u8> = (0..32).collect();
    let owner = crate::fs::WriteOptions {
        mode: 0o600,
        ..Default::default()
    };
    fs::write_file_with(fixture.path(KEY_FILE), key, owner).unwrap();
    let record = concat!(
        r#"{"version":1,"algorithm":"aes-256-gcm","nonce":"xhzRALrTzBdzuDI8","ciphertext":"#,
        r#""NAnjEo0PYCE1Ppi31NRLu6/pL+TT5KoJKg0JIjn78NenU3N3UJ7C+EUVKY217i8E+8AWYr8VZtozIBRNwZhoRJnGXQmBqMFfiAvJU0q/mEKo","#,
        r#""tag":"5WZ6b7gq+TSlZ3ZwzFKWug=="}"#,
        "\n"
    );
    fs::write_file_with(fixture.path("run.inputs.json"), record, owner).unwrap();
    let read = read_private_json(&fixture.dir, "run.inputs.json")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        js_json::stringify(&read),
        "{\"runId\":\"run\",\"vars\":{\"secret\":\"häß \u{2028} 😀\",\"n\":1e+21,\"z\":0,\"a\":[1.5,null]}}"
    );
    // The record is bound to its name, and to its directory's.
    fs::copy_file(fixture.path("run.inputs.json"), fixture.path("other.json"), true).unwrap();
    refused(read_private_json(&fixture.dir, "other.json").await, UNREADABLE);
    let moved = fixture.beside("moved");
    copy_directory(&fixture.dir, &moved);
    refused(read_private_json(&moved, "run.inputs.json").await, UNREADABLE);
}

#[tokio::test]
async fn a_record_is_written_once() {
    let fixture = Fixture::empty();
    assert_eq!(read_private_json(&fixture.dir, "one.json").await.unwrap(), None);
    let value = json!({ "a": [1, "two"] });
    assert!(write_private_json(&fixture.dir, "one.json", &value).await.unwrap());
    assert!(!write_private_json(&fixture.dir, "one.json", &json!({})).await.unwrap());
    assert_eq!(read_private_json(&fixture.dir, "one.json").await.unwrap(), Some(value));
    assert_eq!(read_private_json(&fixture.dir, "none.json").await.unwrap(), None);
    let names = sorted(fs::readdir(&fixture.dir).unwrap());
    assert_eq!(names, [KEY_FILE, "one.json"]);
    let text = fs::read_text(fixture.path("one.json")).unwrap();
    assert!(text.starts_with("{\"version\":1,\"algorithm\":\"aes-256-gcm\",\"nonce\":\"") && text.ends_with("\"}\n"));
    #[cfg(unix)]
    for (name, mode) in [("", 0o700), (KEY_FILE, 0o600), ("one.json", 0o600)] {
        assert_eq!(fs::stat(fixture.path(name)).unwrap().mode & 0o777, mode);
    }
}

#[tokio::test]
async fn first_writers_at_once_agree_on_one_key() {
    let fixture = Fixture::empty();
    let writes = (0..16).map(|index| {
        let (dir, name) = (fixture.dir.clone(), format!("{index}.json"));
        async move { write_private_json(&dir, &name, &index).await }
    });
    // One that lost the race for the key may also find a record of the winner without its key: then it refuses,
    // and wrote nothing.
    let written = futures_util::future::join_all(writes).await;
    assert!(written.iter().any(|result| matches!(result, Ok(true))));
    for (index, result) in written.into_iter().enumerate() {
        let read = read_private_json(&fixture.dir, &format!("{index}.json")).await.unwrap();
        assert_eq!(read, result.is_ok().then(|| json!(index)));
    }
}

#[tokio::test]
async fn a_key_is_never_made_for_records_that_have_none() {
    let fixture = Fixture::new().await;
    fs::unlink(fixture.path(KEY_FILE)).unwrap();
    refused(write_private_json(&fixture.dir, "later.json", &1).await, UNWRITTEN);
    refused(read_private_json(&fixture.dir, "one.json").await, UNREADABLE);
    assert!(!fs::exists(fixture.path(KEY_FILE)));
    // Nor for a switched store, whose key was there before.
    let fixture = Fixture::empty();
    fs::mkdir_mode(&fixture.dir, 0o700).unwrap();
    fs::write_file(fixture.path(SQLITE_KEY_FILE), "short").unwrap();
    fs::chmod(fixture.path(SQLITE_KEY_FILE), 0o600).unwrap();
    refused(write_private_json(&fixture.dir, "one.json", &1).await, UNWRITTEN);
    assert_eq!(fs::readdir(&fixture.dir).unwrap(), [SQLITE_KEY_FILE]);
}

#[tokio::test]
async fn a_switched_store_keeps_its_key_under_the_other_name() {
    let fixture = Fixture::new().await;
    fs::link(fixture.path(KEY_FILE), fixture.path(SQLITE_KEY_FILE)).unwrap();
    fs::unlink(fixture.path(KEY_FILE)).unwrap();
    fs::write_file(fixture.path(KEY_FILE), "this store was switched").unwrap();
    assert_eq!(fixture.read_batch().await.unwrap(), 2);
    assert!(write_private_json(&fixture.dir, "later.json", &1).await.unwrap());
    let ((), reads) = observe_private_reads(9, async || {
        assert_eq!(fixture.read_batch().await?, 2);
        read_private_json(&fixture.dir, "later.json").await.map(drop)
    })
    .await
    .unwrap();
    reads.assert_unchanged().unwrap();
}

#[tokio::test]
async fn whatever_is_wrong_with_a_file_reads_and_writes_refuse() {
    type Harm = fn(&Fixture, &str);
    let harms: &[(&str, Harm)] = &[
        ("gone", |f, name| {
            fs::rm(
                f.path(name),
                RmOptions {
                    recursive: true,
                    ..Default::default()
                },
            )
            .unwrap()
        }),
        ("one bit", |f, name| {
            let at = if name == KEY_FILE {
                0
            } else {
                fs::stat(f.path(name)).unwrap().size as usize - 12
            };
            flip(&f.path(name), at);
        }),
        #[cfg(unix)]
        ("readable by others", |f, name| fs::chmod(f.path(name), 0o744).unwrap()),
        #[cfg(unix)]
        ("a link", |f, name| {
            let saved = f.beside("saved");
            fs::rename(f.path(name), &saved).unwrap();
            fs::symlink(&saved, f.path(name), LinkKind::File).unwrap();
        }),
        ("another key", |f, name| {
            if name == KEY_FILE {
                fs::write_file(f.path(name), [17; 32]).unwrap();
            } else {
                fs::write_file(f.path(name), SECRET).unwrap();
            }
        }),
        ("too long", |f, name| fs::append_file(f.path(name), "}").unwrap()),
    ];
    for name in [KEY_FILE, "one.json"] {
        for (harm, apply) in harms {
            let fixture = Fixture::new().await;
            fixture.read_batch().await.unwrap();
            apply(&fixture, name);
            let single = read_private_json(&fixture.dir, "one.json").await;
            if (*harm, name) == ("gone", "one.json") {
                assert_eq!(single.unwrap(), None);
            } else {
                refused(single, UNREADABLE);
            }
            refused(fixture.read_batch().await, UNREADABLE);
            if name == KEY_FILE {
                refused(write_private_json(&fixture.dir, "later.json", &1).await, UNWRITTEN);
            }
        }
    }
    #[cfg(unix)]
    {
        let fixture = Fixture::new().await;
        fs::chmod(&fixture.dir, 0o755).unwrap();
        refused(read_private_json(&fixture.dir, "one.json").await, UNREADABLE);
        refused(fixture.read_batch().await, UNREADABLE);
        refused(write_private_json(&fixture.dir, "later.json", &1).await, UNWRITTEN);
        assert_eq!(fs::stat(&fixture.dir).unwrap().mode & 0o777, 0o755);
    }
}

#[tokio::test]
async fn an_envelope_has_exactly_its_five_fields() {
    let fixture = Fixture::new().await;
    let path = fixture.path("one.json");
    let good = js_json::parse(&fs::read_text(&path).unwrap()).unwrap();
    let write = |value: &Value| fs::write_file(&path, js_json::stringify(value)).unwrap();
    write(&good);
    assert!(read_private_json(&fixture.dir, "one.json").await.unwrap().is_some());
    for (name, value) in [
        ("version", json!(2)),
        ("version", json!("1")),
        ("algorithm", json!("aes-128-gcm")),
        ("nonce", json!("AAAA")),
        ("tag", json!("")),
        ("ciphertext", json!("")),
        ("extra", json!(1)),
    ] {
        let mut changed = good.clone();
        changed[name] = value;
        write(&changed);
        refused(read_private_json(&fixture.dir, "one.json").await, UNREADABLE);
    }
}

#[tokio::test]
async fn a_validators_error_gives_away_nothing_but_the_fixed_refusal() {
    let fixture = Fixture::new().await;
    refused(
        fixture.batch(async |_| Err::<(), _>(protected_record_invalid())).await,
        INVALID,
    );
    let hostile = [
        OrreryError::plain(SECRET).with_cause(OrreryError::plain(SECRET)),
        OrreryError::new(ErrorCode::RunState, SECRET)
            .with_details(json!({ "secret": SECRET }))
            .with_cause(OrreryError::plain(SECRET)),
        // The words alone are no proof.
        OrreryError::new(ErrorCode::RunState, INVALID).with_details(json!({ "secret": SECRET })),
        OrreryError::new(ErrorCode::RunState, INVALID).attach(SECRET),
        OrreryError::thrown(ThrownKind::String, SECRET),
        OrreryError::thrown(ThrownKind::Undefined, "undefined"),
    ];
    for error in hostile {
        refused(fixture.batch(async |_| Err::<(), _>(error.clone())).await, UNREADABLE);
        let read = async || Ok(vec![read_private_json(&fixture.dir, "one.json").await?]);
        refused(
            validate_private_json(read, async |_| Err::<(), _>(error.clone())).await,
            UNREADABLE,
        );
    }
    let read = async || Ok(vec![read_private_json(&fixture.dir, "one.json").await?]);
    let refusal = validate_private_json(read, async |_| Err::<(), _>(protected_record_invalid())).await;
    refused(refusal, INVALID);
    let missing = async || Ok(vec![read_private_json(&fixture.dir, "none.json").await?]);
    refused(validate_private_json(missing, async |_| Ok(())).await, UNREADABLE);
}

#[tokio::test]
async fn a_marked_refusal_is_made_anew_and_not_handed_on() {
    let fixture = Fixture::new().await;
    // The mark still says which refusal it is. Everything else in it, whoever held the error could have put there.
    let altered = || {
        protected_record_invalid()
            .rewritten(&|_| SECRET.to_owned(), &JsonObject::clone)
            .with_details(json!({ "secret": SECRET }))
            .with_cause(OrreryError::plain(SECRET))
            .attach(SECRET)
    };
    refused(fixture.batch(async |_| Err::<(), _>(altered())).await, INVALID);
    let read = async || Ok(vec![read_private_json(&fixture.dir, "one.json").await?]);
    refused(
        validate_private_json(read, async |_| Err::<(), _>(altered())).await,
        INVALID,
    );
}

/// TypeScript looks for the two key buffers of a replay after it, and finds zeros. What was freed here cannot be
/// looked at, so this holds the types to it, whichever way the replay ends: it keeps a key only as a [`Key`], and
/// a `Key` is nothing but bytes that are cleared when they are dropped.
const _: () = {
    let _: fn(ReplayKey) -> Arc<Key> = |replay| replay.key;
    let _: fn(Key) -> Zeroizing<Vec<u8>> = |Key(bytes)| bytes;
};

#[tokio::test]
async fn a_key_that_changes_under_a_replay_overrides_the_validators_refusal() {
    for kind in ["bytes", "inode", "directory", "missing", "link", "mode"] {
        if cfg!(windows) && ["link", "mode"].contains(&kind) {
            continue;
        }
        for refusing in [false, true] {
            let fixture = Fixture::new().await;
            let key = fixture.path(KEY_FILE);
            let validate = async |_| {
                let saved = fixture.beside("saved");
                match kind {
                    "bytes" => fs::write_file(&key, [17; 32]).unwrap(),
                    "inode" => {
                        fs::copy_file(&key, &saved, true).unwrap();
                        fs::rename(&saved, &key).unwrap();
                    }
                    "directory" => {
                        fs::rename(&fixture.dir, &saved).unwrap();
                        copy_directory(&saved, &fixture.dir);
                    }
                    "missing" => fs::unlink(&key).unwrap(),
                    #[cfg(unix)]
                    "link" => {
                        fs::rename(&key, &saved).unwrap();
                        fs::symlink(&saved, &key, LinkKind::File).unwrap();
                    }
                    _ => fs::chmod(&fixture.dir, 0o755).unwrap(),
                }
                if refusing {
                    Err(protected_record_invalid())
                } else {
                    Ok(())
                }
            };
            refused(fixture.batch(validate).await, UNREADABLE);
        }
    }
}

#[tokio::test]
async fn an_observation_tells_whether_what_it_saw_is_still_so() {
    type Change = fn(&Fixture);
    let changes: &[(&str, Change)] = &[
        ("a record's bytes", |f| flip(&f.path("one.json"), 60)),
        ("the key", |f| fs::write_file(f.path(KEY_FILE), [17; 32]).unwrap()),
        ("a record's file", |f| {
            fs::copy_file(f.path("one.json"), f.beside("saved"), true).unwrap();
            fs::rename(f.beside("saved"), f.path("one.json")).unwrap();
        }),
        ("a record less", |f| fs::unlink(f.path("two.json")).unwrap()),
        ("a record more", |f| {
            fs::copy_file(f.path("one.json"), f.path("o.json"), true).unwrap()
        }),
        ("the absent record", |f| {
            fs::copy_file(f.path("one.json"), f.path("none"), true).unwrap()
        }),
        ("the absent directory", |f| {
            fs::mkdir_mode(f.beside("absent"), 0o700).unwrap()
        }),
        ("the directory", |f| {
            fs::rename(&f.dir, f.beside("saved")).unwrap();
            copy_directory(&f.beside("saved"), &f.dir);
        }),
    ];
    for (change, apply) in changes {
        let fixture = Fixture::new().await;
        let (names, reads) = observe_private_reads(20, async || {
            fixture.read_batch().await?;
            assert!(read_private_json(&fixture.dir, "none").await?.is_none());
            assert!(read_private_json(&fixture.beside("absent"), "x").await?.is_none());
            // The same thing twice counts once.
            fixture.read_batch().await?;
            assert!(private_json_names(&fixture.beside("absent"), "").await?.is_empty());
            private_json_names(&fixture.dir, "").await
        })
        .await
        .unwrap();
        assert_eq!(names, ["one.json", "two.json"]);
        reads.assert_unchanged().unwrap();
        reads.verify_unchanged().await.unwrap();
        // What was not looked at may change.
        fs::write_file(fixture.path("unseen"), "x").unwrap();
        reads.assert_unchanged().unwrap();
        reads.verify_unchanged().await.unwrap();
        apply(&fixture);
        let (asserted, verified) = (reads.assert_unchanged(), reads.verify_unchanged().await);
        refused(asserted, UNREADABLE);
        refused(verified, UNREADABLE);
        assert!(!change.is_empty());
    }
}

#[tokio::test]
async fn a_failed_read_fails_its_observation_even_when_it_is_swallowed() {
    let fixture = Fixture::new().await;
    let refusing = observe_private_reads(20, async || {
        let caught = fixture.batch(async |_| Err::<(), _>(protected_record_invalid())).await;
        refused(caught, INVALID);
        // Everything after it fails the same way.
        refused(read_private_json(&fixture.dir, "one.json").await, INVALID);
        refused(private_json_names(&fixture.dir, "").await, INVALID);
        Ok(SECRET)
    });
    refused(refusing.await, INVALID);
    // Reads that failed would be refused in the same words, so the validators count that they were asked.
    let asked = Cell::new(0);
    let unexpected = || {
        asked.set(asked.get() + 1);
        OrreryError::new(ErrorCode::Internal, SECRET).with_details(json!({ "secret": SECRET }))
    };
    let validating_two = observe_private_reads(20, async || {
        refused(fixture.batch(async |_| Err::<(), _>(unexpected())).await, UNREADABLE);
        Ok(SECRET)
    });
    refused(validating_two.await, UNREADABLE);
    let validating_one = observe_private_reads(20, async || {
        let read = async || Ok(vec![read_private_json(&fixture.dir, "one.json").await?]);
        let caught = validate_private_json(read, async |_| Err::<(), _>(unexpected())).await;
        refused(caught, UNREADABLE);
        Ok(SECRET)
    });
    refused(validating_one.await, UNREADABLE);
    assert_eq!(asked.get(), 2);
    let writing = observe_private_reads(20, async || {
        refused(write_private_json(&fixture.dir, "later.json", &1).await, UNWRITTEN);
        Ok(SECRET)
    });
    refused(writing.await, UNREADABLE);
    let nested = observe_private_reads(20, async || {
        refused(observe_private_reads(1, async || Ok(())).await, UNREADABLE);
        Ok(SECRET)
    });
    refused(nested.await, UNREADABLE);
    flip(&fixture.path("one.json"), 60);
    let reading = observe_private_reads(20, async || {
        refused(read_private_json(&fixture.dir, "one.json").await, UNREADABLE);
        Ok(SECRET)
    });
    refused(reading.await, UNREADABLE);
}

#[tokio::test]
async fn an_observation_has_a_limit_of_records() {
    let fixture = Fixture::new().await;
    // The two records and the key, and with them the enumeration and what it found.
    for (limit, names, fits) in [
        (0, false, false),
        (2, false, false),
        (3, false, true),
        (5, true, false),
        (6, true, true),
    ] {
        let observed = observe_private_reads(limit, async || {
            let _ = fixture.read_batch().await;
            if names {
                let _ = private_json_names(&fixture.dir, "").await;
            }
            Ok(())
        })
        .await;
        if fits {
            observed.unwrap();
        } else {
            refused(observed, LIMIT);
        }
    }
}

#[tokio::test]
async fn an_observation_ends_with_its_work() {
    let fixture = Fixture::new().await;
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (dir, (go, wait)) = (fixture.dir.clone(), tokio::sync::oneshot::channel::<()>());
            let (late, reads) = observe_private_reads(20, async || {
                Ok(orrery_base::spawn(async move {
                    let _ = wait.await;
                    read_private_json(&dir, "one.json").await
                }))
            })
            .await
            .unwrap();
            go.send(()).unwrap();
            refused(late.await.unwrap(), UNREADABLE);
            reads.assert_unchanged().unwrap();
        })
        .await;
    assert!(Path::new(&fixture.path("one.json")).exists());
}

#[tokio::test]
async fn names_are_from_a_listing_that_began_after_the_call() {
    let dir = tempfile::tempdir().unwrap();
    let (path, file) = (dir.path().to_str().unwrap(), |name: &str| dir.path().join(name));
    for name in ["a.1.json", "a.2.json", "b.1.json"] {
        std::fs::write(file(name), "{}").unwrap();
    }
    let names = async |prefix| {
        let mut names = private_json_names(path, prefix).await.unwrap();
        names.sort();
        names
    };
    let mut first = std::pin::pin!(names("a."));
    assert!(futures_util::poll!(first.as_mut()).is_pending());
    // By now that listing has most likely read the directory. On a slow machine it has not, and then what
    // it says is as new as the others: nothing below depends on it.
    std::thread::sleep(std::time::Duration::from_millis(100));
    std::fs::remove_file(file("a.1.json")).unwrap();
    std::fs::write(file("a.3.json"), "{}").unwrap();
    let (second, third) = tokio::join!(names("a."), names("b."));
    assert_eq!(second, ["a.2.json", "a.3.json"]);
    assert_eq!(third, ["b.1.json"]);
    first.await;
    std::fs::remove_file(file("a.3.json")).unwrap();
    assert_eq!(names("a.").await, ["a.2.json"]);
}
