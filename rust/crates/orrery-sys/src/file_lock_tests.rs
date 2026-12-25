//! From `packages/store/test/file-lock-*.test.ts`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex};

use orrery_base::Promise;
use tempfile::TempDir;

use super::*;
use crate::fs::faults;
use crate::identity::{boot_tag, machine_tag_of, windows_boot_tag};
use crate::os;

const DEAD_PID: i64 = 2_147_483_647;
const OTHER_HOST: &str = "orrery-test-other-host.invalid";
const UUID: &str = "0b5e55ed-0000-4000-8000-000000000103";
const OTHER_BOOT_ID: &str = "00000000-0000-4000-8000-000000001197";
const OTHER_MACHINE: &str = "0123456789abcdef";
/// 2020-01-01, in seconds.
const LONG_AGO: f64 = 1_577_836_800.0;

fn here() -> Place {
    Place::here()
}

fn on_host(hostname: &str) -> Place {
    Place {
        hostname: hostname.to_owned(),
        ..here()
    }
}

fn wait(timeout_ms: i64) -> FileLockOptions {
    FileLockOptions {
        timeout_ms: Some(timeout_ms),
        ..FileLockOptions::default()
    }
}

/// Options that also note every holder that was broken.
fn noting(timeout_ms: i64) -> (FileLockOptions, Rc<RefCell<Vec<LockHolder>>>) {
    let broken = Rc::new(RefCell::new(Vec::new()));
    let note = broken.clone();
    let options = FileLockOptions {
        on_broken: Some(Rc::new(move |holder| note.borrow_mut().push(holder))),
        ..wait(timeout_ms)
    };
    (options, broken)
}

struct Dir {
    dir: TempDir,
    lock: String,
}

impl Dir {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let lock = path::join(&[&dir.path().to_string_lossy(), "catalog.lock"]);
        Self { dir, lock }
    }

    /// A lock that somebody left, with a token of this name and these contents.
    fn left(name: &str, contents: &str) -> Self {
        let this = Self::new();
        fs::sync::mkdir(&this.lock).unwrap();
        fs::sync::write_file(path::join(&[&this.lock, name]), contents).unwrap();
        this
    }

    fn left_by(holder: &Value) -> Self {
        let name = format!("owner.{}.{UUID}.json", holder["pid"]);
        Self::left(&name, &js_json::stringify(holder))
    }

    /// What is in the lock directory: names and contents.
    fn tokens(&self) -> Vec<(String, String)> {
        let names = fs::sync::readdir(&self.lock).unwrap_or_default();
        let read = |name: String| {
            let text = fs::sync::read_text(path::join(&[&self.lock, &name])).unwrap();
            (name, text)
        };
        names.into_iter().map(read).collect()
    }

    fn age(&self) {
        for (name, _) in self.tokens() {
            fs::sync::utimes(path::join(&[&self.lock, &name]), LONG_AGO, LONG_AGO).unwrap();
        }
        fs::sync::utimes(&self.lock, LONG_AGO, LONG_AGO).unwrap();
    }

    fn is_empty(&self) -> bool {
        fs::sync::readdir(self.dir.path()).unwrap().is_empty()
    }

    /// The error of a contender that did not get the lock. What it wanted to do never began, which the error by
    /// itself does not show: a lock can also fail once its work is done.
    async fn shut_out(&self, here: &Place, options: &FileLockOptions) -> OrreryError {
        let entered = Cell::new(false);
        let result = lock_at(here, &self.lock, options, async |_| {
            entered.set(true);
            Ok(())
        })
        .await;
        assert!(!entered.get(), "the work ran");
        result.unwrap_err()
    }

    /// The lock is not cleared and its token stays as it is. Gives back `details.holder`.
    async fn refused(&self, here: &Place, options: &FileLockOptions) -> Value {
        let before = self.tokens();
        let error = self.shut_out(here, options).await;
        assert!(error.is(ErrorCode::StoreLockTimeout), "{error:?}");
        let details = error.details().unwrap().clone();
        assert_eq!(details["path"], json!(self.lock));
        assert_eq!(details["timeoutMs"], json!(options.timeout_ms.unwrap()));
        assert_eq!(self.tokens(), before);
        details["holder"].clone()
    }

    async fn taken(&self, here: &Place, options: &FileLockOptions) {
        let written = lock_at(here, &self.lock, options, async |_| Ok("written")).await;
        assert_eq!(written.unwrap(), "written");
        assert!(self.is_empty());
    }
}

/// Whether two JSON objects agree on every key of the first.
fn matches(expected: &Value, given: &Value) {
    for (key, value) in expected.as_object().unwrap() {
        assert_eq!(&given[key], value, "{key} of {given}");
    }
}

mod cross_host {
    use super::*;

    #[tokio::test]
    async fn never_breaks_another_hosts_lock_even_an_ancient_one() {
        for pid in [DEAD_PID, i64::from(process::pid())] {
            let left = Dir::left_by(&json!({ "pid": pid, "at": 0, "host": OTHER_HOST }));
            let (options, broken) = noting(50);
            left.refused(&here(), &options).await;
            assert!(broken.borrow().is_empty());
        }
    }

    #[tokio::test]
    async fn never_breaks_a_lock_whose_token_names_no_host() {
        let left = Dir::left_by(&json!({ "pid": DEAD_PID, "at": 0 }));
        left.refused(&here(), &wait(0)).await;
    }

    #[tokio::test]
    async fn a_holder_on_one_host_shuts_out_a_writer_on_another_until_it_releases() {
        let dir = Dir::new();
        let (released, release) = Promise::<()>::with_resolver();
        let (holding, entered) = Promise::<()>::with_resolver();
        // Host B takes the lock through the real protocol and holds it.
        let host_b = on_host("host-b");
        let unlimited = FileLockOptions::default();
        let holder = lock_at(&host_b, &dir.lock, &unlimited, async |_| {
            entered.resolve(());
            released.await;
            Ok(())
        });
        let host_a = on_host("host-a");
        let contender = async {
            holding.await;
            let tokens = dir.tokens();
            assert_eq!(tokens.len(), 1);
            assert_eq!(js_json::parse(&tokens[0].1).unwrap()["host"], json!("host-b"));
            // Host A sees a token recording a different hostname and refuses to judge it.
            let holder = dir.refused(&host_a, &wait(50)).await;
            assert_eq!(holder["where"], json!("other-host"));
            release.resolve(());
        };
        let (held, ()) = tokio::join!(holder, contender);
        held.unwrap();
        dir.taken(&host_a, &unlimited).await;
    }

    #[tokio::test]
    async fn recovers_only_once_an_operator_removes_the_abandoned_lock_by_hand() {
        let left = Dir::left_by(&json!({ "pid": DEAD_PID, "at": 0, "host": OTHER_HOST }));
        left.refused(&here(), &wait(0)).await;
        std::fs::remove_dir_all(&left.lock).unwrap();
        left.taken(&here(), &wait(0)).await;
    }

    #[tokio::test]
    async fn still_recovers_a_dead_owner_recorded_by_this_host() {
        let left = Dir::left_by(&json!({ "pid": DEAD_PID, "at": 0, "host": os::hostname() }));
        let (options, broken) = noting(0);
        left.taken(&here(), &options).await;
        assert_eq!(*broken.borrow(), [LockHolder { pid: DEAD_PID, at: 0.0 }]);
    }
}

mod heartbeat {
    use super::*;

    /// A Linux domain and machine that are this process's own.
    fn linux() -> Option<(String, String)> {
        let boot = boot_of(liveness_domain()?)?;
        Some((boot, machine_tag()?.to_owned()))
    }

    fn mtime(dir: &Dir) -> i128 {
        let (name, _) = &dir.tokens()[0];
        fs::sync::stat(path::join(&[&dir.lock, name])).unwrap().mtime_ns
    }

    #[tokio::test]
    async fn records_the_machine_and_the_beat_and_moves_the_tokens_time_while_the_lock_is_held() {
        let dir = Dir::new();
        with_file_lock(&dir.lock, &FileLockOptions::default(), async |_| {
            let holder = js_json::parse(&dir.tokens()[0].1).unwrap();
            matches(
                &json!({ "pid": process::pid(), "host": os::hostname(), "beat": LOCK_HEARTBEAT_MS }),
                &holder,
            );
            assert_eq!(holder.get("machine").and_then(Value::as_str), machine_tag());
            assert_eq!(holder.get("domain").and_then(Value::as_str), liveness_domain());
            dir.age();
            let before = mtime(&dir);
            tokio::time::sleep(Duration::from_millis(LOCK_HEARTBEAT_MS * 5 / 2)).await;
            assert!(mtime(&dir) > before);
            Ok(())
        })
        .await
        .unwrap();
        assert!(dir.is_empty());
    }

    #[tokio::test]
    async fn stops_when_the_lock_is_released_and_a_touch_never_recreates_a_removed_token() {
        let dir = Dir::new();
        let beat_and_a_half = Duration::from_millis(LOCK_HEARTBEAT_MS * 3 / 2);
        with_file_lock(&dir.lock, &FileLockOptions::default(), async |_| {
            tokio::time::sleep(beat_and_a_half).await;
            Ok(())
        })
        .await
        .unwrap();
        tokio::time::sleep(beat_and_a_half).await;
        assert!(dir.is_empty());
    }

    #[tokio::test]
    async fn never_clears_a_dead_looking_pid_from_another_pid_namespace_of_this_boot() {
        let Some((boot, _)) = linux() else { return };
        let domain = format!("linux:{boot}:pid:[1]");
        assert_ne!(Some(domain.as_str()), liveness_domain());
        let host = os::hostname();
        let left = Dir::left_by(&json!({ "pid": DEAD_PID, "at": 0, "host": host, "domain": domain }));
        let holder = left.refused(&here(), &wait(30)).await;
        let expected = json!({ "where": "other-namespace", "host": host, "pid": DEAD_PID, "heartbeat": "none" });
        matches(&expected, &holder);
        // The order of the keys is part of what a client reads.
        let keys: Vec<&String> = holder.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["token", "host", "pid", "where", "heartbeat", "watchedMs"]);
    }

    #[tokio::test]
    async fn never_clears_another_machines_token_that_shares_this_host_name() {
        if linux().is_none() {
            return;
        }
        let left = Dir::left_by(&json!({
            "pid": DEAD_PID, "at": 0, "host": os::hostname(),
            "domain": format!("linux:{OTHER_BOOT_ID}:pid:[4026531836]"),
            "machine": OTHER_MACHINE, "beat": LOCK_HEARTBEAT_MS,
        }));
        let holder = left.refused(&here(), &wait(30)).await;
        matches(
            &json!({ "where": "other-machine", "heartbeat": "not-watched" }),
            &holder,
        );
    }

    #[tokio::test]
    async fn still_clears_this_machines_token_from_an_earlier_boot() {
        let Some((_, machine)) = linux() else { return };
        let left = Dir::left_by(&json!({
            "pid": process::pid(), "at": 0, "host": os::hostname(),
            "domain": format!("linux:{OTHER_BOOT_ID}:pid:[4026531836]"), "machine": machine,
        }));
        left.taken(&here(), &wait(30)).await;
    }

    #[tokio::test]
    async fn never_clears_a_token_with_a_domain_this_process_cannot_read() {
        let left =
            Dir::left_by(&json!({ "pid": DEAD_PID, "at": 0, "host": os::hostname(), "domain": "darwin:unknown" }));
        let holder = left.refused(&here(), &wait(30)).await;
        assert_eq!(holder["where"], json!("other-machine"));
    }

    #[tokio::test]
    async fn a_live_holders_heartbeat_is_seen_beating() {
        let dir = Dir::new();
        let (released, release) = Promise::<()>::with_resolver();
        let (holding, entered) = Promise::<()>::with_resolver();
        let unlimited = FileLockOptions::default();
        let holder = with_file_lock(&dir.lock, &unlimited, async |_| {
            entered.resolve(());
            released.await;
            Ok(())
        });
        let contender = async {
            holding.await;
            let error = dir.shut_out(&here(), &wait(2_500)).await;
            assert!(error.is(ErrorCode::StoreLockTimeout));
            matches(
                &json!({ "where": "here", "pid": process::pid(), "heartbeat": "beating" }),
                &error.details().unwrap()["holder"],
            );
            release.resolve(());
        };
        let (held, ()) = tokio::join!(holder, contender);
        held.unwrap();
    }

    #[tokio::test]
    async fn a_holder_whose_heartbeat_stood_still_the_whole_wait_is_reported_silent_and_still_not_cleared() {
        let left = Dir::left_by(&json!({ "pid": DEAD_PID, "at": 0, "host": OTHER_HOST, "beat": LOCK_HEARTBEAT_MS }));
        let silent = i64::try_from(LOCK_SILENT_AFTER_MS).unwrap();
        let holder = left.refused(&here(), &wait(silent + 300)).await;
        matches(
            &json!({ "where": "other-host", "host": OTHER_HOST, "heartbeat": "silent" }),
            &holder,
        );
        assert!(holder["watchedMs"].as_i64().unwrap() >= silent);
    }

    #[tokio::test]
    async fn a_malformed_holder_record_stays_unknown_evidence_and_still_times_out() {
        for contents in ["null", "42", "[1]", "\"holder\"", "{", ""] {
            let left = Dir::left("owner.7.0b5e55ed-0000-4000-8000-000000000103.json", contents);
            let holder = left.refused(&here(), &wait(20)).await;
            matches(&json!({ "where": "unknown", "heartbeat": "none" }), &holder);
            let keys: Vec<&String> = holder.as_object().unwrap().keys().collect();
            assert_eq!(keys, ["where", "heartbeat", "watchedMs", "token"]);
        }
    }

    #[tokio::test]
    async fn an_empty_lock_directory_names_no_holder() {
        let dir = Dir::new();
        fs::sync::mkdir(&dir.lock).unwrap();
        let holder = dir.refused(&here(), &wait(20)).await;
        matches(&json!({ "where": "unknown", "heartbeat": "none" }), &holder);
        assert_eq!(holder.get("token"), None);
    }

    #[tokio::test]
    async fn keeps_at_most_one_touch_in_flight_and_skips_the_ticks_that_find_it_busy() {
        #[derive(Default)]
        struct Touches {
            in_flight: AtomicU32,
            most: AtomicU32,
            calls: AtomicU32,
        }
        let dir = Dir::new();
        let touches = Arc::new(Touches::default());
        // Each touch takes two and a half beats.
        let _slow = {
            let (touches, lock) = (touches.clone(), dir.lock.clone());
            faults::on(move |call| {
                if call.syscall == "utime" && call.path.starts_with(&lock) {
                    touches.calls.fetch_add(1, SeqCst);
                    let in_flight = touches.in_flight.fetch_add(1, SeqCst) + 1;
                    touches.most.fetch_max(in_flight, SeqCst);
                    std::thread::sleep(Duration::from_millis(LOCK_HEARTBEAT_MS * 5 / 2));
                    touches.in_flight.fetch_sub(1, SeqCst);
                }
                None
            })
        };
        with_file_lock(&dir.lock, &FileLockOptions::default(), async |_| {
            tokio::time::sleep(Duration::from_millis(LOCK_HEARTBEAT_MS * 9 / 2)).await;
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(touches.most.load(SeqCst), 1);
        // Four ticks while held; the ones that found a touch running were skipped.
        let calls = touches.calls.load(SeqCst);
        assert!((1..=2).contains(&calls), "{calls}");
        assert_eq!(touches.in_flight.load(SeqCst), 0);
        assert!(dir.is_empty());
    }
}

mod reboot {
    use super::*;

    fn other_boot() -> String {
        format!("linux:{OTHER_BOOT_ID}:pid:[4026531836]")
    }

    fn is_linux() -> bool {
        liveness_domain().is_some() && machine_tag().is_some()
    }

    /// A token naming this test process: a pid that is alive here, as a reused pid is after a reboot.
    fn left(contents: &str, boot: Option<&str>, machine: Option<&str>) -> Dir {
        let boot = boot.map_or(String::new(), |boot| format!("{}-", boot.replace('-', "")));
        let machine = machine
            .filter(|_| !boot.is_empty())
            .map_or(String::new(), |machine| format!("{machine}-"));
        Dir::left(
            &format!("owner.{}.{boot}{machine}{UUID}.json", process::pid()),
            contents,
        )
    }

    fn holder(host: &str, domain: Option<&str>, at: i64) -> String {
        let mut holder = json!({ "pid": process::pid(), "at": at, "host": host });
        if let Some(domain) = domain {
            holder["domain"] = json!(domain);
        }
        js_json::stringify(&holder)
    }

    fn provable() -> FileLockOptions {
        FileLockOptions {
            recovery: Recovery::Provable,
            ..wait(30)
        }
    }

    #[tokio::test]
    async fn clears_a_token_from_another_boot_whose_pid_is_alive_again() {
        if is_linux() {
            let left = left(&holder(&os::hostname(), Some(&other_boot()), date::now()), None, None);
            left.taken(&here(), &wait(30)).await;
        }
    }

    #[tokio::test]
    async fn keeps_a_live_holder_of_this_boot_however_old_its_timestamps() {
        if is_linux() {
            let left = left(&holder(&os::hostname(), liveness_domain(), 0), None, None);
            left.age();
            left.refused(&here(), &wait(30)).await;
        }
    }

    #[tokio::test]
    async fn keeps_a_live_holder_whatever_its_clock_said() {
        // The wall clock is not asked, so a holder's time a year away changes nothing.
        let year = 365 * 24 * 3_600_000;
        for at in [date::now() - year, date::now() + year] {
            for domain in [None, liveness_domain()] {
                let left = left(&holder(&os::hostname(), domain, at), None, None);
                left.refused(&here(), &wait(30)).await;
                // A clock corrected forward leaves the token's file behind as well as the time in it.
                left.age();
                left.refused(&here(), &wait(30)).await;
            }
        }
    }

    #[tokio::test]
    async fn never_clears_another_hosts_token_even_from_another_boot() {
        let left = left(&holder(OTHER_HOST, Some(&other_boot()), 0), None, None);
        left.refused(&here(), &wait(30)).await;
    }

    #[tokio::test]
    async fn clears_a_torn_token_whose_name_records_this_machine_in_another_boot() {
        if is_linux() {
            left("", Some(OTHER_BOOT_ID), machine_tag())
                .taken(&here(), &wait(30))
                .await;
        }
    }

    #[tokio::test]
    async fn keeps_a_torn_token_from_another_boot_of_another_or_an_unnamed_machine() {
        for machine in [Some(OTHER_MACHINE), None] {
            left("", Some(OTHER_BOOT_ID), machine).refused(&here(), &wait(30)).await;
        }
    }

    #[tokio::test]
    async fn keeps_a_torn_token_whose_name_records_this_boot_or_no_boot_however_old() {
        for boot in [boot_tag(), None] {
            let torn = left("", boot.as_deref(), machine_tag());
            torn.age();
            torn.refused(&here(), &wait(30)).await;
        }
    }

    #[tokio::test]
    async fn keeps_an_empty_lock_directory_however_old() {
        let empty = Dir::new();
        fs::sync::mkdir(&empty.lock).unwrap();
        empty.age();
        empty.refused(&here(), &wait(30)).await;
    }

    #[tokio::test]
    async fn names_this_boot_and_this_machine_in_every_new_token() {
        let dir = Dir::new();
        with_file_lock(&dir.lock, &wait(30), async |_| {
            let tokens = dir.tokens();
            let origin = match (boot_tag(), machine_tag()) {
                (Some(boot), Some(machine)) => format!("{boot}-{machine}-"),
                _ => String::new(),
            };
            let start = format!("owner.{}.{origin}", process::pid());
            assert_eq!(tokens.len(), 1);
            assert!(tokens[0].0.starts_with(&start), "{tokens:?}");
            assert!(is_token(&tokens[0].0));
            assert_eq!(named(&tokens[0].0).is_some(), !origin.is_empty());
            Ok(())
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn leaves_all_of_these_to_a_person_under_provable_recovery() {
        left(&holder(&os::hostname(), Some(&other_boot()), 0), None, None)
            .refused(&here(), &provable())
            .await;
        left("", Some(OTHER_BOOT_ID), machine_tag())
            .refused(&here(), &provable())
            .await;
    }

    /// A lock left by a power cut on Windows (#947). A token names the boot counter and a tag of the machine
    /// instead of a Linux boot id. Runs on every platform: the place is given.
    mod windows {
        use super::*;

        const GUID: &str = "3f2504e0-4f89-11d3-9a0c-0305e82c3301";

        fn this_machine() -> String {
            machine_tag_of(GUID, &os::hostname())
        }

        /// The daemon in TypeScript must know this one's tokens and the other way round, so the tag is held to
        /// what its formula (`machineTag` in `file-lock.ts`) gave in Node:
        /// ``createHash("sha256").update(`${id.toLowerCase()}\n${hostname}`).digest("hex").slice(0, 16)``.
        #[test]
        fn a_machine_has_the_tag_that_typescript_gives_it() {
            for id in [GUID, &GUID.to_uppercase()] {
                assert_eq!(machine_tag_of(id, "orrery-test-host"), "b51db91d87325f49");
            }
        }

        fn windows(identity: Option<(u64, &str)>) -> Place {
            Place {
                hostname: os::hostname(),
                domain: None,
                boot: identity.map(|(boot, _)| windows_boot_tag(boot)),
                machine: identity.map(|(_, guid)| machine_tag_of(guid, &os::hostname())),
                windows: true,
            }
        }

        fn this_start() -> Place {
            windows(Some((0x2a, GUID)))
        }

        fn left_in(contents: &str, boot: Option<u64>, machine: &str) -> Dir {
            left(contents, boot.map(windows_boot_tag).as_deref(), Some(machine))
        }

        fn holder_now() -> String {
            holder(&os::hostname(), None, date::now())
        }

        #[tokio::test]
        async fn clears_a_token_from_an_earlier_start_of_this_machine() {
            for contents in [holder_now(), String::new()] {
                left_in(&contents, Some(0x29), &this_machine())
                    .taken(&this_start(), &wait(30))
                    .await;
            }
        }

        #[tokio::test]
        async fn keeps_a_live_holder_of_this_start() {
            for contents in [holder_now(), String::new()] {
                left_in(&contents, Some(0x2a), &this_machine())
                    .refused(&this_start(), &wait(30))
                    .await;
            }
        }

        #[tokio::test]
        async fn keeps_a_token_from_another_machine_or_with_no_start_in_its_name() {
            let other = machine_tag_of("00000000-0000-4000-8000-000000000947", &os::hostname());
            for contents in [holder_now(), String::new()] {
                left_in(&contents, Some(0x29), &other)
                    .refused(&this_start(), &wait(30))
                    .await;
            }
            left_in(&holder_now(), None, &this_machine())
                .refused(&this_start(), &wait(30))
                .await;
        }

        #[tokio::test]
        async fn fails_closed_when_the_start_or_the_machine_cannot_be_read() {
            // Windows gives both or neither. Linux can have a boot without a machine id, and the other way round.
            let no_start = Place {
                boot: None,
                ..this_start()
            };
            let no_machine = Place {
                machine: None,
                ..this_start()
            };
            for place in [windows(None), no_start, no_machine] {
                left_in("", Some(0x29), &this_machine())
                    .refused(&place, &wait(30))
                    .await;
            }
        }

        #[tokio::test]
        async fn leaves_it_to_a_person_under_provable_recovery() {
            for contents in [holder_now(), String::new()] {
                left_in(&contents, Some(0x29), &this_machine())
                    .refused(&this_start(), &provable())
                    .await;
            }
        }

        #[tokio::test]
        async fn names_this_start_and_this_machine_in_every_new_token() {
            let dir = Dir::new();
            lock_at(&this_start(), &dir.lock, &wait(30), async |_| {
                let start = format!(
                    "owner.{}.{:0>32}-{}-",
                    process::pid(),
                    "2a",
                    machine_tag_of(GUID, &os::hostname())
                );
                let tokens = dir.tokens();
                assert_eq!(tokens.len(), 1);
                assert!(tokens[0].0.starts_with(&start), "{tokens:?}");
                Ok(())
            })
            .await
            .unwrap();
        }
    }
}

mod still_held {
    use super::*;

    #[tokio::test]
    async fn passes_while_the_token_is_there_and_fails_closed_once_it_is_gone() {
        let dir = Dir::new();
        with_file_lock(&dir.lock, &FileLockOptions::default(), async |held| {
            held.still_held().await?;
            // As if another process recovered the lock: this holder's token is gone.
            for (name, _) in dir.tokens() {
                fs::sync::unlink(path::join(&[&dir.lock, &name])).unwrap();
            }
            let lost = held.still_held().await.unwrap_err();
            assert!(lost.is(ErrorCode::StoreLockLost));
            assert_eq!(
                lost.message(),
                format!("lock {} is no longer held by this writer", dir.lock)
            );
            assert_eq!(lost.details().unwrap()["path"], json!(dir.lock));
            Ok(())
        })
        .await
        .unwrap();
    }

    fn left_by(domain: Option<&str>) -> Dir {
        let mut holder = json!({ "pid": DEAD_PID, "at": 0, "host": os::hostname() });
        if let Some(domain) = domain {
            holder["domain"] = json!(domain);
        }
        Dir::left(
            &format!("owner.{DEAD_PID}.dead-beef.json"),
            &js_json::stringify(&holder),
        )
    }

    fn config(timeout_ms: i64) -> FileLockOptions {
        FileLockOptions {
            timeout_ms: Some(timeout_ms),
            ..CONFIG_FILE_LOCK
        }
    }

    #[tokio::test]
    async fn leaves_a_dead_holders_lock_for_a_person_unless_it_proves_the_same_domain() {
        let macos = Place {
            domain: None,
            boot: None,
            machine: None,
            ..here()
        };
        let windows = Place {
            boot: Some(windows_boot_tag(0x2a)),
            machine: Some(OTHER_MACHINE.to_owned()),
            windows: true,
            ..macos.clone()
        };
        for place in [here(), windows, macos] {
            for domain in [None, Some("linux:00000000-0000-0000-0000-000000000000:pid:[1]")] {
                let left = left_by(domain);
                left.refused(&place, &config(100)).await;
                // The default mode, by host name, still clears the same lock. Only where no boot is known can
                // the one that the holder recorded not be told from this one.
                if domain.is_none() || place.boot.is_some() {
                    left.taken(&place, &wait(1_000)).await;
                } else {
                    left.refused(&place, &wait(30)).await;
                }
            }
        }
    }

    #[tokio::test]
    async fn clears_a_dead_holders_lock_that_names_this_domain() {
        if let Some(domain) = liveness_domain() {
            left_by(Some(domain)).taken(&here(), &config(1_000)).await;
        }
    }
}

mod sharing {
    use super::*;

    #[tokio::test]
    async fn retries_a_sharing_failure_under_the_bounded_wait_without_removing_the_holder() {
        for code in ["EPERM", "EACCES"] {
            let dir = Dir::new();
            let contents = js_json::stringify(&json!({ "pid": process::pid(), "at": date::now() }));
            fs::sync::write_file(&dir.lock, &contents).unwrap();
            let refused = Arc::new(AtomicU32::new(0));
            let _once = {
                let (refused, lock) = (refused.clone(), dir.lock.clone());
                faults::on(move |call| {
                    let first = call.syscall == "mkdir" && call.path == lock && refused.fetch_add(1, SeqCst) == 0;
                    first.then(|| NodeError::of(code, "mkdir"))
                })
            };
            let windows = Place {
                windows: true,
                ..here()
            };
            let error = dir.shut_out(&windows, &wait(0)).await;
            assert!(error.is(ErrorCode::StoreLockTimeout), "{error:?}");
            assert_eq!(refused.load(SeqCst), 1);
            assert_eq!(fs::sync::read_text(&dir.lock).unwrap(), contents);
            // Once the actual holder releases, the same caller may proceed normally.
            fs::sync::unlink(&dir.lock).unwrap();
            dir.taken(&windows, &wait(1_000)).await;
        }
    }

    #[tokio::test]
    async fn does_not_hide_permission_errors_on_other_platforms() {
        let dir = Dir::new();
        let _denied = {
            let lock = dir.lock.clone();
            faults::on(move |call| (call.path == lock).then(|| NodeError::of("EPERM", call.syscall)))
        };
        let elsewhere = Place {
            windows: false,
            ..here()
        };
        let error = dir.shut_out(&elsewhere, &wait(0)).await;
        assert_eq!(error.errno(), Some("EPERM"));
        let judged = break_with(false, &dir.lock, |_, _| true).await;
        assert_eq!(judged.unwrap_err().errno(), Some("EPERM"));
        let judged = break_with(true, &dir.lock, |_, _| true).await;
        assert_eq!(judged.unwrap(), Broken::Live);
    }
}

mod recovery {
    use super::*;

    /// Something one thread waits for and another says.
    #[derive(Default)]
    struct Signal(Mutex<bool>, Condvar);

    impl Signal {
        fn say(&self) {
            *self.0.lock().unwrap() = true;
            self.1.notify_all();
        }

        fn wait(&self) {
            let _said = self.1.wait_while(self.0.lock().unwrap(), |said| !*said).unwrap();
        }
    }

    /// Holds back the first two removals of the dead token: the first until the second arrives, and the
    /// second until a successor holds the lock.
    #[derive(Default)]
    struct Delays {
        removers: AtomicU32,
        both_read: Signal,
        owner_entered: Signal,
    }

    #[tokio::test]
    async fn a_delayed_stale_remover_cannot_unlink_a_successor_after_another_remover_won() {
        let name = format!("owner.{DEAD_PID}.dead-beef.json");
        let holder = json!({ "pid": DEAD_PID, "at": 0, "host": os::hostname() });
        let dir = Dir::left(&name, &js_json::stringify(&holder));
        let delays = Arc::new(Delays::default());
        let _delayed = {
            let (delays, dead) = (delays.clone(), path::join(&[&dir.lock, &name]));
            faults::on(move |call| {
                if call.syscall == "unlink" && call.path == dead {
                    if delays.removers.fetch_add(1, SeqCst) == 0 {
                        delays.both_read.wait();
                    } else {
                        delays.both_read.say();
                        delays.owner_entered.wait();
                    }
                }
                None
            })
        };
        let (owner_entered, entered) = Promise::<()>::with_resolver();
        let (released, release) = Promise::<()>::with_resolver();
        let (one_failed, failed) = Promise::<()>::with_resolver();
        let inside = Cell::new(0);
        let contender = async || {
            let result = with_file_lock(&dir.lock, &wait(0), async |_| {
                assert_eq!(inside.replace(1), 0);
                delays.owner_entered.say();
                entered.resolve(());
                released.clone().await;
                inside.set(0);
                Ok(())
            })
            .await;
            if let Err(error) = &result {
                assert!(error.is(ErrorCode::StoreLockTimeout), "{error:?}");
                failed.resolve(());
            }
            result
        };
        let third = async {
            owner_entered.await;
            let overlap = dir.shut_out(&here(), &wait(0)).await;
            assert!(overlap.is(ErrorCode::StoreLockTimeout));
            // The other contender saw the same obsolete token; its delayed unlink cannot touch the
            // successor's differently named token or remove its directory.
            one_failed.await;
            assert_eq!(delays.removers.load(SeqCst), 2);
            assert_eq!(dir.tokens().len(), 1);
            release.resolve(());
        };
        let (first, second, ()) = tokio::join!(contender(), contender(), third);
        assert_eq!(u32::from(first.is_ok()) + u32::from(second.is_ok()), 1);
        assert!(dir.is_empty());
    }
}

/// What only Rust can do: drop a holder half way.
mod dropped {
    use super::*;

    async fn until(condition: impl Fn() -> bool) {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    #[tokio::test]
    async fn a_dropped_holder_gives_up_its_lock_only_after_its_writes_have_landed() {
        let dir = Dir::new();
        let written = path::join(&[&dir.dir.path().to_string_lossy(), "written"]);
        let (go, wait_for_go) = std::sync::mpsc::channel::<()>();
        let slow_write = {
            let written = written.clone();
            move || {
                wait_for_go.recv().unwrap();
                fs::sync::write_file(written, "late")
            }
        };
        let unlimited = FileLockOptions::default();
        let holder = with_file_lock(&dir.lock, &unlimited, async |_| {
            fs::blocking(slow_write).await?;
            Ok(())
        });
        let dropped = tokio::time::timeout(Duration::from_millis(100), holder).await;
        assert!(dropped.is_err());
        // The write is still on its way, and so the lock is still taken.
        dir.refused(&here(), &wait(50)).await;
        go.send(()).unwrap();
        let options = wait(5_000);
        let landed = with_file_lock(&dir.lock, &options, async |_| Ok(fs::sync::read_text(&written)?));
        assert_eq!(landed.await.unwrap(), "late");
    }

    #[tokio::test]
    async fn a_dropped_waiter_leaves_nothing_behind() {
        let dir = Dir::new();
        let unlimited = FileLockOptions::default();
        for pause in 0..20 {
            let taking = with_file_lock(&dir.lock, &unlimited, async |_| {
                std::future::pending::<()>().await;
                Ok(())
            });
            let dropped = tokio::time::timeout(Duration::from_micros(pause * 40), taking).await;
            assert!(dropped.is_err());
            until(|| dir.is_empty()).await;
        }
        dir.taken(&here(), &wait(1_000)).await;
    }

    /// The machine may refuse one, and the lock would stay.
    #[tokio::test(flavor = "local")]
    async fn giving_up_a_lock_starts_no_thread() {
        let (go, wait_for_go) = std::sync::mpsc::channel::<()>();
        let (tell, told) = std::sync::mpsc::channel();
        let slow = tokio::task::spawn_local(fs::blocking(move || {
            wait_for_go.recv().unwrap();
            Ok::<_, NodeError>(())
        }));
        tokio::task::yield_now().await;
        fs::after_open_calls(move || tell.send(std::thread::current().name().map(str::to_owned)).unwrap());
        assert!(told.try_recv().is_err());
        go.send(()).unwrap();
        slow.await.unwrap().unwrap();
        // The threads of the pool and of the tests have a name. One that was started for this has none.
        let name = tokio::task::spawn_blocking(move || told.recv_timeout(Duration::from_secs(5)));
        assert!(name.await.unwrap().unwrap().is_some());
    }
}

mod lease_record {
    use super::*;

    fn file(contents: &str) -> (TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = path::join(&[&dir.path().to_string_lossy(), "lease.json"]);
        fs::sync::write_file(&path, contents).unwrap();
        (dir, path)
    }

    #[tokio::test]
    async fn is_removed_only_when_it_is_stale() {
        let (dir, path) = file("held");
        let judged = break_if_stale(&path, |text, mtime| text != "held" || mtime <= 0.0).await;
        assert_eq!(judged.unwrap(), Broken::Live);
        assert_eq!(break_if_stale(&path, |_, _| true).await.unwrap(), Broken::Broken);
        assert!(fs::sync::readdir(dir.path()).unwrap().is_empty());
        assert_eq!(break_if_stale(&path, |_, _| true).await.unwrap(), Broken::Gone);
    }

    #[tokio::test]
    async fn is_put_back_when_a_successor_took_its_place() {
        let (dir, path) = file("dead");
        let judged = break_if_stale(&path, |_, _| {
            // Another waiter broke it, and a new holder has linked its own.
            let next = format!("{path}.next");
            fs::sync::write_file(&next, "successor").unwrap();
            fs::sync::rename(&next, &path).unwrap();
            true
        });
        assert_eq!(judged.await.unwrap(), Broken::Gone);
        assert_eq!(fs::sync::read_text(&path).unwrap(), "successor");
        assert_eq!(fs::sync::readdir(dir.path()).unwrap().len(), 1);
    }

    #[test]
    fn names_its_holder() {
        let holder = |pid, at| Some(LockHolder { pid, at });
        assert_eq!(parse_lock_holder(r#"{"pid":7,"at":1.5,"x":0}"#), holder(7, 1.5));
        for other in ["", "null", "[]", r#"{"pid":7}"#, r#"{"pid":"7","at":1}"#] {
            assert_eq!(parse_lock_holder(other), None, "{other}");
        }
    }
}

#[test]
fn a_token_is_told_from_any_other_name() {
    let boot = "0".repeat(32);
    let full = format!("owner.12.{boot}-{OTHER_MACHINE}-{UUID}.json");
    assert_eq!(named(&full), Some((boot.as_str(), OTHER_MACHINE)));
    for token in ["owner.1.a.json", "owner.1.dead-beef.json", &full] {
        assert!(is_token(token), "{token}");
    }
    assert_eq!(named(&format!("owner.12.{boot}-{UUID}.json")), None);
    for other in [
        "owner..a.json",
        "owner.1..json",
        "owner.1.A.json",
        "owner.1.a.jsonx",
        "owner.1.a.b.json",
        "xowner.1.a.json",
        "owner.-1.a.json",
        "owner.1.json",
    ] {
        assert!(!is_token(other), "{other}");
    }
}
