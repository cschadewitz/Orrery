//! `hooks-acceptance-kill.test.ts` (#1948, H6 and H11): at-least-once delivery under a real kill, and
//! signed `http` requests that the receiver checks each time, the redelivery included.
//!
//! A daemon's dispatcher runs in a process of its own, over a file hook journal and effect outbox: this
//! test program itself, started on `daemon_process` below. The test kills it with SIGKILL in the middle
//! of a delivery, then starts another over the same store to recover. The delivery is then made again
//! under the same id, as a redelivery, once; it ends in exactly one final state; and a further restart
//! sends nothing.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::rc::Rc;
use std::sync::LazyLock;

use async_trait::async_trait;
use hmac::{Hmac, KeyInit as _, Mac as _};
use orrery_base::{Json, Result, json};
use orrery_core::hooks::{DeclaredHook, HookCommandVariables};
use orrery_hooks::hook_runner::{HookSecrets, hook_completion_accepted};
use orrery_hooks::hooks::{HookDispatcherOptions, HookHttpEffects, HookTrustReader};
use orrery_js::json::{from_value, parse, parse_slice, stringify};
use orrery_model::HookEventName as Event;
use orrery_store::{
    EffectState, HookDelivery, HookDeliveryState, HookTrustCheck, HookTrustInput, HookTrustStoreOptions,
    HookTrustSubjectInput, TrustedHook, open_hook_trust_store,
};
use orrery_testkit::local;
use sha2::Sha256;
use tokio::process::{Child, Command};

use crate::harness::*;
use crate::http_hooks::{anywhere_here, effect_ends, first_then, http_outbox, sent};
#[cfg(unix)]
use crate::processes::SIGKILL;
use crate::processes::{Where, node, read_json};
use crate::sink::{Received, Sink};
use crate::support::*;

/// What the daemon process is to do, as JSON: `base`, `mode`, `hook`, `trust` and `backoffMs`.
const DAEMON: &str = "ORRERY_TEST_HOOK_DAEMON";
/// No real credential: a new one in each run. The daemon's process is given it in its environment.
static SIGNING: LazyLock<String> = LazyLock::new(orrery_sys::crypto::random_uuid);

/// The daemon process. In mode `deliver` it opens the delivery of the run's start and waits to be
/// killed; in mode `recover` it recovers, waits until every delivery is final, and writes what it
/// reported to `recovered.json`.
#[test]
fn daemon_process() {
    let Ok(asked) = std::env::var(DAEMON) else {
        return;
    };
    let asked = parse(&asked).unwrap();
    let text = |key: &str| asked[key].as_str().unwrap().to_owned();
    let fixture = Fixture::over(&text("base"));
    let notify = hook("notify", asked["hook"].clone());
    let backoff_ms = asked["backoffMs"].as_u64().unwrap();
    local(async {
        let (runner, _) = real_runner().await;
        let ran: Rc<RefCell<Vec<Json>>> = Rc::default();
        let setup = Setup::new(&fixture, vec![notify.clone()], runner)
            .scoped(|scope| scope.allowed_urls = anywhere_here())
            .with(|options| {
                options.boot_id = format!("boot-{}", std::process::id());
                options.setup.secrets = Some(signing());
                options.setup.trust = match text("trust").as_str() {
                    "store" => {
                        let store = open_hook_trust_store(&fixture.store_dir, HookTrustStoreOptions::default());
                        Rc::new(store.unwrap())
                    }
                    "pinned" => Rc::new(TrustsInPlace(hang_once(&fixture))),
                    _ => Grants::of(&[notify]),
                };
                options.http_effects = Some(HookHttpEffects::new(
                    http_outbox(&fixture),
                    Rc::new(orrery_js::date::now_iso),
                    None,
                ));
                options.backoff_ms = Some(Rc::new(move |_| backoff_ms));
                told(options, ran.clone());
            });
        let daemon = setup.build().await;
        if text("mode") == "deliver" {
            daemon.accept(Event::RunStarted).await;
            std::future::pending::<()>().await;
        }
        daemon.dispatcher.recover(Vec::new()).await;
        daemon.dispatcher.settled().await;
        // `settled` does not wait out a backoff.
        eventually(async || {
            daemon.dispatcher.settled().await;
            let deliveries = deliveries(&fixture).await;
            let open = [HookDeliveryState::Pending, HookDeliveryState::Running];
            deliveries.iter().all(|delivery| !open.contains(&delivery.state))
        })
        .await;
        daemon.dispatcher.close().await;
        let problems: Vec<Json> = daemon
            .problems
            .borrow()
            .iter()
            .map(|told| json!(told.code.as_str()))
            .collect();
        let summary = json!({ "problems": problems, "ran": *ran.borrow() });
        fs::write(recovered(&fixture), stringify(&summary)).unwrap();
    });
}

/// Keep what the dispatcher says of each delivery that ran.
fn told(options: &mut HookDispatcherOptions, ran: Rc<RefCell<Vec<Json>>>) {
    options.ran = Some(Rc::new(move |told| {
        ran.borrow_mut().push(json!({
            "deliveryId": told.delivery.delivery_id,
            "state": told.delivery.state.as_str(),
            "handler": told.handler.map(|handler| handler.as_str()),
        }));
    }));
}

/// The signing key, read from the environment through the secret catalogue, as a configured `env`
/// secret is.
fn signing() -> HookSecrets {
    let catalog = json!({ "sign": { "host": "local", "provider": "env", "name": "HOOK_SIGNING" } });
    HookSecrets {
        catalog: from_value(catalog).unwrap(),
        host_id: "local".to_owned(),
        authorize: Rc::new(|_| Box::pin(async { Ok(()) })),
        read: None,
    }
}

fn recovered(fixture: &Fixture) -> PathBuf {
    Path::new(&fixture.base).join("recovered.json")
}

/// The daemons of one test, each its own process over the same store.
struct Daemons<'a> {
    fixture: &'a Fixture,
    hook: Json,
    trust: &'static str,
}

impl Daemons<'_> {
    fn start(&self, mode: &str, backoff_ms: u64) -> Child {
        let asked = json!({
            "base": self.fixture.base,
            "mode": mode,
            "hook": self.hook,
            "trust": self.trust,
            "backoffMs": backoff_ms,
        });
        let test = format!("{}::daemon_process", module_path!().split_once("::").unwrap().1);
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &test])
            .env(DAEMON, stringify(&asked))
            .env("HOOK_SIGNING", SIGNING.as_str())
            // A killed daemon leaves its hook's scratch directory: with the fixture, it goes.
            .env("TMPDIR", &self.fixture.base)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap()
    }

    /// A daemon that has the delivery of the run's start to make.
    fn deliver(&self, backoff_ms: u64) -> Child {
        self.start("deliver", backoff_ms)
    }

    /// Start a daemon that recovers and stops. The problems it reported and what it ran.
    async fn recover(&self) -> (Json, Json) {
        let _ = fs::remove_file(recovered(self.fixture));
        let output = self.start("recover", 10).wait_with_output().await.unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{said}");
        let mut summary: Json = read_json(recovered(self.fixture));
        (summary["problems"].take(), summary["ran"].take())
    }
}

/// Kill a daemon as a power cut or the OOM killer would: no handler runs.
async fn kill(mut daemon: Child) {
    daemon.start_kill().unwrap();
    let ended = daemon.wait().await.unwrap();
    #[cfg(unix)]
    assert_eq!(std::os::unix::process::ExitStatusExt::signal(&ended), Some(SIGKILL));
    assert!(!ended.success());
}

async fn deliveries(fixture: &Fixture) -> Vec<HookDelivery> {
    let journal = stored(fixture);
    let mut all = Vec::new();
    for id in journal.list().await.unwrap() {
        all.extend(journal.deliveries(&id).await.unwrap());
    }
    all
}

/// The one delivery there is.
async fn delivery(fixture: &Fixture) -> HookDelivery {
    let mut all = deliveries(fixture).await;
    assert_eq!(all.len(), 1, "{all:?}");
    all.remove(0)
}

/// The lock directories under `dir`. A writer's lock is released after its record is committed, so a
/// reader can see the record while the lock is still there. A kill between the removal of the lock's
/// token and that of its directory leaves an empty directory, which no contender removes by design (no
/// evidence of a dead owner), so the next daemon would wait out the lock timeout. A kill that is meant
/// to land while the daemon waits, not while it writes, first waits for every lock to be released.
fn held_locks(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut held = Vec::new();
    for entry in entries {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|extension| extension == "lock") {
            held.push(path);
        } else if path.is_dir() {
            held.extend(held_locks(&path));
        }
    }
    held
}

/// What a receiver does with the signing secret: HMAC-SHA256 of the exact body, compared in constant time.
fn verifies(signature: &str, body: &[u8], key: &str) -> bool {
    let hex = signature.strip_prefix("sha256=").unwrap();
    let byte = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).unwrap();
    let got: Vec<u8> = (0..hex.len()).step_by(2).map(byte).collect();
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).unwrap();
    mac.update(body);
    mac.verify_slice(&got).is_ok()
}

fn signature(received: &Received) -> &str {
    &received.headers["orrery-signature"]
}

fn all_verify(sink: &Sink) -> bool {
    let received = sink.received.borrow();
    received
        .iter()
        .all(|request| verifies(signature(request), &request.body, &SIGNING))
}

fn http_hook(url: &str) -> Json {
    json!({ "event": "run.started", "http": { "url": url, "signingKey": { "secret": "sign" } } })
}

mod an_http_delivery_survives_a_killed_daemon_signed_every_time {
    use super::*;

    #[test]
    fn killed_with_the_request_in_flight_it_is_redelivered_once_under_the_same_id() {
        local(async {
            // The first request is never answered: the daemon dies waiting for it.
            let sink = Sink::new(first_then(None, 200)).await;
            let fixture = Fixture::new();
            let daemons = Daemons {
                fixture: &fixture,
                hook: http_hook(&sink.url),
                trust: "stub",
            };
            let first = daemons.deliver(10);
            eventually(async || sink.count() == 1).await;
            kill(first).await;
            assert_eq!(end(&delivery(&fixture).await), ("running", None, 1));
            assert_eq!(effect_ends(&fixture).await, [(1, EffectState::Pending, None)]);

            let (problems, ran) = daemons.recover().await;
            assert_eq!(problems, json!([]));
            let id = parse_slice(&sink.received.borrow()[0].body).unwrap()["deliveryId"].clone();
            let id = id.as_str().unwrap().to_owned();
            assert_eq!(sent(&sink), [(id.clone(), false), (id.clone(), true)]);
            // Each body verifies under the signing secret; nothing else does.
            assert!(all_verify(&sink));
            {
                let received = sink.received.borrow();
                let (first, second) = (&received[0], &received[1]);
                let changed = [second.body.as_slice(), b" "].concat();
                assert!(!verifies(signature(second), &changed, &SIGNING));
                assert!(!verifies(signature(second), &second.body, &format!("{}x", *SIGNING)));
                assert!(!verifies(signature(first), &second.body, &SIGNING));
            }

            let made = delivery(&fixture).await;
            assert_eq!(made.delivery_id, id);
            assert_eq!((end(&made), made.redeliveries), (("succeeded", None, 2), 1));
            assert_eq!(
                effect_ends(&fixture).await,
                [
                    (1, EffectState::Uncertain, Some("interrupted")),
                    (2, EffectState::Success, None)
                ]
            );
            assert_eq!(
                ran,
                json!([{ "deliveryId": id, "state": "succeeded", "handler": "http" }])
            );

            // Another restart sends nothing more.
            daemons.recover().await;
            assert_eq!(sink.count(), 2);
            // The signing secret is in no store file.
            let kept = files_text(Path::new(&fixture.store_dir));
            assert!(kept.contains(&id) && !kept.contains(SIGNING.as_str()));
        });
    }

    #[test]
    fn killed_while_a_retry_waits_out_its_backoff_the_pending_delivery_is_sent_once_more() {
        local(async {
            let sink = Sink::new(first_then(Some(503), 204)).await;
            let fixture = Fixture::new();
            let store = Path::new(&fixture.store_dir);
            let daemons = Daemons {
                fixture: &fixture,
                hook: http_hook(&sink.url),
                trust: "stub",
            };
            let first = daemons.deliver(3_000);
            eventually(async || {
                let waits =
                    |delivery: &HookDelivery| delivery.state == HookDeliveryState::Pending && delivery.attempts == 1;
                deliveries(&fixture).await.first().is_some_and(waits) && held_locks(store).is_empty()
            })
            .await;
            kill(first).await;
            assert!(held_locks(store).is_empty());
            assert_eq!(sink.count(), 1);
            assert_eq!(end(&delivery(&fixture).await), ("pending", Some("http-status"), 1));

            let (problems, _) = daemons.recover().await;
            assert_eq!(problems, json!([]));
            let made = delivery(&fixture).await;
            let id = made.delivery_id.clone();
            assert_eq!(sent(&sink), [(id.clone(), false), (id, true)]);
            assert!(all_verify(&sink));
            assert_eq!(end(&made), ("succeeded", None, 2));
        });
    }
}

/// Trust `hook` in the fixture's store as an owner does: reviewed, then trusted exactly as reviewed.
async fn trust(fixture: &Fixture, hook: &DeclaredHook) {
    let store = open_hook_trust_store(&fixture.store_dir, HookTrustStoreOptions::default()).unwrap();
    let (variables, roots) = (fixture.variables(), fixture.roots());
    let subject = || HookTrustSubjectInput {
        hook,
        variables: &variables,
        roots: &roots,
    };
    let reviewed = store.inspect(subject()).await.unwrap();
    let input = HookTrustInput {
        subject: subject(),
        reviewed: &reviewed,
        by: "owner",
    };
    store.trust(input).await.unwrap();
}

/// Where the program of the command hook is.
fn hang_once(fixture: &Fixture) -> String {
    format!("{}/hooks/hang-once.mjs", fixture.config_dir)
}

/// Trusts every hook with the program at this path, for where the trust store does not open.
struct TrustsInPlace(String);

#[async_trait(?Send)]
impl HookTrustReader for TrustsInPlace {
    async fn check(&self, hook: &DeclaredHook, _: &HookCommandVariables) -> Result<HookTrustCheck> {
        Ok(HookTrustCheck::Trusted(TrustedHook {
            r#ref: hook.r#ref.clone(),
            trust_hash: sha("t"),
            program: Some(self.0.clone()),
            program_digest: Some(sha(&fs::read_to_string(&self.0).unwrap())),
            interpreter: Some(node().to_owned()),
            server_definition: None,
        }))
    }
}

/// Each line the hook wrote: a run of it.
fn runs(record: &str) -> Vec<Json> {
    let text = fs::read_to_string(record).unwrap_or_default();
    // A line without its end is one that is still being written.
    let whole = text.split_inclusive('\n').filter(|line| line.ends_with('\n'));
    whole.map(|line| parse(line).unwrap()).collect()
}

/// A killed daemon takes its command hook with it, and the next one runs the hook again. Only the pid
/// namespace's `verified` end lets it succeed; a control group's `observed` end fails the delivery.
/// Where command hooks are refused, the hook never starts and the delivery fails closed.
#[test]
fn a_command_hook_ends_with_its_killed_daemon_and_is_run_again_by_the_next() {
    local(async {
        let fixture = Fixture::new();
        let record = format!("{}/record.jsonl", fixture.base);
        fs::copy(
            repository("packages/engine/test/fixtures/hooks-acceptance/hang-once.mjs"),
            hang_once(&fixture),
        )
        .unwrap();
        let definition = json!({
            "event": "run.started",
            "command": {
                "program": "${ORRERY_HOOKS_DIR}/hang-once.mjs",
                "interpreter": node(),
                "args": [record],
            },
        });
        // The daemon runs the copy the trust store pinned. The store does not open on Windows here.
        let trusts = if cfg!(windows) {
            "pinned"
        } else {
            trust(&fixture, &hook("notify", definition.clone())).await;
            "store"
        };
        let daemons = Daemons {
            fixture: &fixture,
            hook: definition,
            trust: trusts,
        };
        let (_, route) = real_runner().await;
        let first = daemons.deliver(10);
        let Some(route) = route else {
            // Nothing to kill during a run: the runner refuses before anything starts.
            let store = Path::new(&fixture.store_dir);
            eventually(async || {
                let failed = |delivery: &HookDelivery| delivery.state == HookDeliveryState::Failed;
                deliveries(&fixture).await.first().is_some_and(failed) && held_locks(store).is_empty()
            })
            .await;
            kill(first).await;
            assert_eq!(end(&delivery(&fixture).await), ("failed", Some("refused"), 1));
            assert_eq!(daemons.recover().await.1, json!([]));
            assert!(!Path::new(&record).exists());
            return;
        };

        eventually(async || runs(&record).len() == 1).await;
        let started = runs(&record).remove(0);
        assert_eq!(started["redelivery"], false);
        let id = started["deliveryId"].clone();
        let process: Where = from_value(started).unwrap();
        assert!(process.still_running());
        kill(first).await;
        // The hook's processes end with the daemon that started them.
        eventually(async || !process.still_running()).await;
        assert_eq!(end(&delivery(&fixture).await), ("running", None, 1));

        let (_, ran) = daemons.recover().await;
        let made: Vec<(Json, Json)> = runs(&record)
            .iter()
            .map(|run| (run["deliveryId"].clone(), run["redelivery"].clone()))
            .collect();
        assert_eq!(made, [(id.clone(), json!(false)), (id.clone(), json!(true))]);
        let redelivered = delivery(&fixture).await;
        assert_eq!(json!(redelivered.delivery_id), id);
        let state = if hook_completion_accepted(route.best(), route.assurance()) {
            assert_eq!(
                (end(&redelivered), redelivered.redeliveries),
                (("succeeded", None, 2), 1)
            );
            let outcome = redelivered.outcome.as_ref().unwrap();
            assert_eq!(outcome.completion.unwrap().as_str(), route.best().as_str());
            assert_eq!(outcome.assurance, route.assurance());
            "succeeded"
        } else {
            assert_eq!(end(&redelivered), ("failed", Some("completion-unverified"), 2));
            "failed"
        };
        assert_eq!(ran, json!([{ "deliveryId": id, "state": state, "handler": "command" }]));

        // Another restart runs nothing more.
        daemons.recover().await;
        assert_eq!(runs(&record).len(), 2);
    });
}
