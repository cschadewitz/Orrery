//! A TypeScript process and this one on the same files. `ORRERY_ORACLE=1` runs these; see rust/vectors/README.md.

use orrery_js::json::{parse, stringify};
use orrery_sys::file_lock::{FileLockOptions, with_file_lock};
use orrery_sys::fs;
use orrery_sys::protected_file::{read_private_json, read_private_json_batch, write_private_json};
use orrery_vectors::{Answer, Oracle};
use serde_json::{Value, json};

struct Dir(tempfile::TempDir);

impl Dir {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn path(&self, name: &str) -> String {
        self.0.path().join(name).to_str().unwrap().to_owned()
    }
}

/// What JavaScript and Rust could write differently.
fn values() -> Vec<Value> {
    [
        "null",
        "\"\"",
        "1e21",
        "0.1",
        "[]",
        "{}",
        r#"{"b":1,"a":[true,{"c":null}],"1":"é😀\u2028\ud800\"\\"}"#,
    ]
    .iter()
    .map(|text| parse(text).unwrap())
    .chain([json!("x".repeat(100_000))])
    .collect()
}

#[tokio::test]
async fn each_reads_the_private_records_of_the_other() {
    let Some(mut oracle) = Oracle::start("store/files") else {
        return;
    };
    // Whoever is first makes the key.
    for rust_first in [false, true] {
        let temporary = Dir::new();
        let dir = temporary.path("private-execution");
        let mut names = Vec::new();
        for (index, value) in values().into_iter().enumerate() {
            let name = format!("record-{index}.json");
            if (index % 2 == 0) == rust_first {
                assert!(write_private_json(&dir, &name, &value).await.unwrap());
            } else {
                let input = stringify(&json!({ "dir": dir, "name": name, "value": value }));
                assert_eq!(oracle.ask("write-private", &input), Answer::json(&true));
            }
            let text = stringify(&value);
            let input = stringify(&json!({ "dir": dir, "name": name }));
            assert_eq!(
                oracle.ask("read-private", &input),
                Answer::Output(text.clone()),
                "{name}"
            );
            let read = read_private_json(&dir, &name).await.unwrap().unwrap();
            assert_eq!(stringify(&read), text, "{name}");
            names.push(name);
        }
        let all = stringify(&values());
        let input = stringify(&json!({ "dir": dir, "names": names }));
        assert_eq!(oracle.ask("read-private-batch", &input), Answer::Output(all.clone()));
        let read = read_private_json_batch(&dir, &names, async |records| Ok(records)).await;
        assert_eq!(stringify(&read.unwrap()), all);
    }
}

#[tokio::test]
async fn a_lock_keeps_the_other_out() {
    const TIMES: usize = 150;
    let temporary = Dir::new();
    let (lock, file, log) = (
        temporary.path("count.lock"),
        temporary.path("count"),
        temporary.path("log"),
    );
    fs::write_file(&file, "0").await.unwrap();
    let input = stringify(&json!({ "lock": lock, "file": file, "log": log, "times": TIMES }));
    if Oracle::start("store/files").is_none() {
        return;
    }
    let others: Vec<_> = (0..2)
        .map(|_| {
            let input = input.clone();
            tokio::task::spawn_blocking(move || {
                let mut oracle = Oracle::start("store/files").unwrap();
                oracle.ask("count", &input)
            })
        })
        .collect();
    let options = FileLockOptions::default();
    let mut mine = 0;
    while mine < TIMES || others.iter().any(|other| !other.is_finished()) {
        with_file_lock(&lock, &options, async |_| {
            let next = fs::read_text(&file).await?.parse::<usize>().unwrap() + 1;
            fs::write_file(&file, next.to_string()).await?;
            fs::append_file(&log, format!("{next}\n")).await?;
            Ok(())
        })
        .await
        .unwrap();
        mine += 1;
    }
    for other in others {
        assert_eq!(other.await.unwrap(), Answer::Output(r#"{"$":"undefined"}"#.to_owned()));
    }
    let total = 2 * TIMES + mine;
    let expected: String = (1..=total).map(|number| format!("{number}\n")).collect();
    assert_eq!(fs::read_text(&log).await.unwrap(), expected);
    assert!(!fs::exists(&lock).await);
}

/// A waiter in the other language names this holder as its own language would.
#[tokio::test]
async fn a_waiter_reads_the_holders_token() {
    let Some(mut oracle) = Oracle::start("store/files") else {
        return;
    };
    let temporary = Dir::new();
    let lock = temporary.path("held.lock");
    let input = stringify(&json!({ "lock": lock, "timeoutMs": 2500 }));
    let options = FileLockOptions::default();
    let (theirs, mine) = with_file_lock(&lock, &options, async |_| {
        let theirs = tokio::task::spawn_blocking(move || oracle.ask("refused", &input))
            .await
            .unwrap();
        let options = FileLockOptions {
            timeout_ms: Some(2500),
            ..Default::default()
        };
        let mine = with_file_lock(&lock, &options, async |_| Ok(())).await.unwrap_err();
        Ok((theirs, mine))
    })
    .await
    .unwrap();
    let Answer::Error(theirs) = theirs else {
        panic!("it must not take the lock: {theirs:?}")
    };
    let theirs = parse(&theirs).unwrap();
    assert_eq!(theirs["code"], mine.code().as_str());
    assert_eq!(theirs["message"], mine.message());
    let (theirs, mine) = (&theirs["details"]["holder"], mine.detail("holder").unwrap());
    assert_eq!(theirs["heartbeat"], "beating");
    for field in ["where", "heartbeat"] {
        assert_eq!(theirs[field], mine[field], "{theirs} {mine}");
    }
    assert_eq!(theirs.as_object().unwrap().len(), mine.as_object().unwrap().len());
}
