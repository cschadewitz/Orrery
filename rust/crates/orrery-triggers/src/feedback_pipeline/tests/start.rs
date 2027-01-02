//! packages/cli/test/feedback-sealed-verify-1852.test.ts, "orrery serve's composition
//! (startFeedbackTriggers)": what each setting and answer of the host gives verify, and what is
//! logged. The case on this system's bubblewrap runs only where it is offered; under
//! `ORRERY_REQUIRE_VERIFY_ISOLATION=1` (the feedback verify inputs workflow) it must.

use orrery_model::{FeedbackTriggersConfig, FeedbackTriggersConfigVerifyIsolation};
use orrery_schema::Parse as _;
use orrery_store::{InMemoryLeaseStore, JsonlDurableInboxOptions, ProtectedIntakePayloadStore, jsonl_intake_journal};
use orrery_testkit::Lines;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use super::*;
use crate::feedback_reads::{FeedbackReads, FeedbackReadsWiring};
use crate::feedback_sealed_verify::{FeedbackSealedVerify, FeedbackSealedVerifyHost};
use crate::trigger_admission::testing::FakeAdmissions;
use crate::triggers_model::TriggerSourceState;
use crate::verify_inputs::{FeedbackVerifyHostRoot, system_feedback_verify_isolation};

fn isolation() -> FeedbackVerifyIsolation {
    let root = |path: &str| FeedbackVerifyHostRoot {
        path: path.to_owned(),
        link: None,
    };
    FeedbackVerifyIsolation {
        bubblewrap: "/usr/bin/bwrap".to_owned(),
        version: "bubblewrap 0.9.0".to_owned(),
        host_roots: vec![root("/usr"), root("/opt/node")],
        covered: vec!["/usr/local".to_owned()],
        scratch: Vec::new(),
    }
}

/// A host that offers `offer`; it keeps what it was asked.
struct FakeHost {
    offer: Option<FeedbackVerifyIsolation>,
    offers: RefCell<Vec<Vec<String>>>,
    problems: RefCell<Vec<String>>,
}

impl FakeHost {
    fn offering(offer: Option<FeedbackVerifyIsolation>) -> Rc<Self> {
        Rc::new(FakeHost {
            offer,
            offers: RefCell::default(),
            problems: RefCell::default(),
        })
    }
}

#[async_trait(?Send)]
impl FeedbackSealedVerifyHost for FakeHost {
    fn platform(&self) -> &str {
        "linux"
    }

    fn bubblewrap(&self) -> Option<String> {
        Some("/usr/bin/bwrap".to_owned())
    }

    async fn toolchain_problem(&self, path: &str) -> Result<Option<String>> {
        self.problems.borrow_mut().push(path.to_owned());
        Ok(None)
    }

    async fn offer(&self, toolchain: &[String], _: &[String]) -> Result<Option<FeedbackVerifyIsolation>> {
        self.offers.borrow_mut().push(toolchain.to_vec());
        Ok(self.offer.clone())
    }
}

fn set(toolchain: &str) -> Option<FeedbackTriggersConfig> {
    Some(FeedbackTriggersConfig {
        verify_isolation: Some(FeedbackTriggersConfigVerifyIsolation {
            toolchain: vec![toolchain.to_owned()],
            scratch: None,
        }),
    })
}

/// What `serve` gives [`start_feedback_triggers`], over empty stores in `dir`. Without a `host`, this
/// system's is asked.
async fn wiring(
    dir: &TempDir,
    triggers: Option<FeedbackTriggersConfig>,
    host: Option<Rc<FakeHost>>,
    logger: Rc<Lines>,
) -> FeedbackTriggersWiring {
    let config = Rc::new(OrreryConfig {
        feedback_triggers: triggers,
        ..OrreryConfig::parse(&json!({})).unwrap()
    });
    FeedbackTriggersWiring {
        config_dir: dir.path().to_str().unwrap().to_owned(),
        store_dir: dir.path().join("store").to_str().unwrap().to_owned(),
        workspace_id: "ws_1".to_owned(),
        config: Rc::new(move || config.clone()),
        credentials: Rc::new(CredentialStore::in_memory().unwrap()),
        audit: None,
        leases: Rc::new(InMemoryLeaseStore::default()),
        holder: "daemon-1".to_owned(),
        logger,
        orchestrator: world::engine(),
        admissions: Some(Rc::new(FakeAdmissions::default())),
        authorizer: world::authorizer().await,
        profile_digest: Rc::new(|_| Box::pin(async { Ok(None) })),
        control: None,
        reads: None,
        sealed_verify_host: host.map(|host| -> Rc<dyn FeedbackSealedVerifyHost> { host }),
    }
}

struct Served {
    /// Closed already.
    started: Option<FeedbackTriggers>,
    lines: Rc<Lines>,
}

impl Served {
    fn sealed_verify(&self) -> &FeedbackSealedVerify {
        self.started.as_ref().unwrap().sealed_verify.as_ref().unwrap()
    }

    /// What verify gets.
    fn isolation(&self) -> Option<FeedbackVerifyIsolation> {
        let pipeline = self.started.as_ref().unwrap().pipeline.as_ref().unwrap();
        let isolation = pipeline.node_source().verify_isolation();
        isolation.map(|isolation| (*isolation).clone())
    }
}

async fn serve(triggers: Option<FeedbackTriggersConfig>, host: Option<Rc<FakeHost>>) -> Served {
    let (dir, lines) = (tempfile::tempdir().unwrap(), Lines::new());
    let started = start_feedback_triggers(wiring(&dir, triggers, host, lines.clone()).await);
    let started = started.await.unwrap();
    if let Some(started) = &started {
        started.close().await;
    }
    Served { started, lines }
}

#[tokio::test(flavor = "local")]
async fn setting_absent_asks_nothing_gives_verify_nothing_says_nothing() {
    let _flags = only_features(&["feedback-triggers"]);
    let host = FakeHost::offering(Some(isolation()));
    let served = serve(None, Some(host.clone())).await;
    assert_eq!(*served.sealed_verify(), FeedbackSealedVerify::Absent);
    assert_eq!(served.isolation(), None);
    assert!(host.offers.borrow().is_empty() && host.problems.borrow().is_empty());
    assert_eq!(served.lines.all().len(), 0);
}

#[tokio::test(flavor = "local")]
async fn set_and_offered_the_hosts_isolation_is_what_verify_gets() {
    let _flags = only_features(&["feedback-triggers"]);
    let host = FakeHost::offering(Some(isolation()));
    let mut triggers = set("/opt/node");
    let verify = triggers.as_mut().unwrap().verify_isolation.as_mut().unwrap();
    verify.scratch = Some(vec!["coverage".to_owned()]);
    let served = serve(triggers, Some(host.clone())).await;
    let available = FeedbackSealedVerify::Available {
        toolchain: vec!["/opt/node".to_owned()],
        scratch: vec!["coverage".to_owned()],
        bubblewrap: "/usr/bin/bwrap".to_owned(),
        version: "bubblewrap 0.9.0".to_owned(),
    };
    assert_eq!(*served.sealed_verify(), available);
    assert_eq!(served.isolation(), Some(isolation()));
    let [line] = &served.lines.all()[..] else {
        panic!("one line is logged");
    };
    assert_eq!(line.level, LogLevel::Info);
    let fields = json!({
        "bubblewrap": "/usr/bin/bwrap",
        "version": "bubblewrap 0.9.0",
        "toolchain": ["/opt/node"],
        "scratch": ["coverage"],
    });
    assert_eq!(orrery_base::Json::from(line.fields.clone()), fields);
    // Asked once, at the start.
    assert_eq!(host.offers.borrow().len(), 1);
}

#[tokio::test(flavor = "local")]
async fn set_and_unavailable_verify_gets_nothing_and_the_reason_is_logged() {
    let _flags = only_features(&["feedback-triggers"]);
    let served = serve(set("/opt/node"), Some(FakeHost::offering(None))).await;
    let FeedbackSealedVerify::Unavailable { reason, .. } = served.sealed_verify() else {
        panic!("{:?}", served.sealed_verify());
    };
    assert!(reason.contains("probe"), "{reason}");
    assert_eq!(served.isolation(), None);
    let [line] = &served.lines.all()[..] else {
        panic!("one line is logged");
    };
    assert_eq!(line.level, LogLevel::Warn);
    assert_eq!(
        line.message,
        "feedback triggers: sealed verify is set but this host does not offer it; verify evidence stays provisional \
         and every push is held (verify-provisional)"
    );
    let fields = json!({ "reason": reason, "toolchain": ["/opt/node"] });
    assert_eq!(orrery_base::Json::from(line.fields.clone()), fields);
}

#[tokio::test(flavor = "local")]
async fn starts_nothing_with_the_flag_off_whatever_the_setting_says() {
    let _flags = only_features(&[]);
    let host = FakeHost::offering(Some(isolation()));
    let served = serve(set("/opt/node"), Some(host.clone())).await;
    assert!(served.started.is_none());
    assert!(host.offers.borrow().is_empty());
}

/// Node's install directory, the toolchain of the TypeScript's own tests.
fn node_toolchain() -> Option<String> {
    let path = std::env::var_os("PATH")?;
    let node = std::env::split_paths(&path)
        .map(|dir| dir.join("node"))
        .find(|node| node.is_file())?;
    Some(node.canonicalize().ok()?.parent()?.parent()?.to_str()?.to_owned())
}

#[tokio::test(flavor = "local")]
async fn on_this_systems_bubblewrap_serve_gives_verify_the_toolchain_of_the_systems_node() {
    let _flags = only_features(&["feedback-triggers"]);
    let toolchain = node_toolchain();
    let offered = match &toolchain {
        Some(toolchain) => system_feedback_verify_isolation(std::slice::from_ref(toolchain), &[])
            .await
            .unwrap(),
        None => None,
    };
    let required = std::env::var("ORRERY_REQUIRE_VERIFY_ISOLATION").is_ok_and(|value| value == "1");
    assert!(offered.is_some() || !required, "this host offers no isolation");
    let (Some(toolchain), Some(_)) = (toolchain, offered) else {
        return;
    };
    let served = serve(set(&toolchain), None).await;
    let sealed = served.sealed_verify();
    assert!(matches!(sealed, FeedbackSealedVerify::Available { .. }), "{sealed:?}");
    let roots = served.isolation().unwrap().host_roots;
    assert!(roots.iter().any(|root| root.path == toolchain), "{roots:?}");
}

#[tokio::test(flavor = "local")]
async fn without_an_admission_model_only_intake_runs() {
    let _flags = only_features(&["feedback-triggers"]);
    let (dir, host) = (tempfile::tempdir().unwrap(), FakeHost::offering(Some(isolation())));
    let wiring = FeedbackTriggersWiring {
        admissions: None,
        ..wiring(&dir, set("/opt/node"), Some(host.clone()), Lines::new()).await
    };
    let started = start_feedback_triggers(wiring).await.unwrap().unwrap();
    assert!(started.pipeline.is_none() && started.sealed_verify.is_none());
    assert!(host.offers.borrow().is_empty());
    started.close().await;
}

#[tokio::test(flavor = "local")]
async fn gives_the_reads_the_health_its_poller_records() {
    let _flags = only_features(&["feedback-triggers"]);
    let dir = tempfile::tempdir().unwrap();
    // A binding without a principal: blocked before any request.
    let bindings = Rc::new(FileFeedbackBindingStore::for_config_dir(dir.path().to_str().unwrap()));
    let binding = FeedbackBinding {
        revision: 1,
        principal: None,
        ..lanes::binding()
    };
    bindings.create(binding).await.unwrap();
    let mut wiring = wiring(&dir, None, None, Lines::new()).await;
    let reads = FeedbackReads::new(FeedbackReadsWiring {
        store_dir: wiring.store_dir.clone(),
        workspace_id: "ws_1".to_owned(),
        bindings,
        journal: Rc::new(jsonl_intake_journal(
            &wiring.store_dir,
            JsonlDurableInboxOptions::default(),
        )),
        payloads: Rc::new(ProtectedIntakePayloadStore::new(&wiring.store_dir)),
    });
    wiring.reads = Some(reads.clone());
    let source = reads.source();
    let started = start_feedback_triggers(wiring).await.unwrap().unwrap();
    let polled = async {
        loop {
            match source.health("fb-1").await.unwrap() {
                Some(health) if health.reason.is_some() => break health,
                _ => tokio::time::sleep(Duration::from_millis(5)).await,
            }
        }
    };
    let health = tokio::time::timeout(Duration::from_secs(5), polled).await.unwrap();
    assert_eq!(health.state, TriggerSourceState::Failing);
    assert_eq!(health.reason, Some(FeedbackReasonCode::SourceSecretUnavailable));
    started.close().await;
}
