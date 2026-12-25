//! packages/cli/test/feedback-sealed-verify-1852.test.ts, the cases of `feedbackSealedVerify`:
//! absent, nothing is asked; set, only the host's own answer makes it available, and anything else is
//! unavailable, with the reason.
//!
//! The case on this system's bubblewrap runs only where it is offered, like the other verify input
//! tests; under `ORRERY_REQUIRE_VERIFY_ISOLATION=1` (the feedback verify inputs workflow) it must.

use std::cell::RefCell;

use orrery_base::{OrreryError, json};
use orrery_js::regexp;
use orrery_model::{FeedbackTriggersConfigVerifyIsolation, OrreryConfig};
use orrery_schema::Parse as _;
use pretty_assertions::assert_eq;

use super::*;
use crate::verify_inputs::FeedbackVerifyHostRoot;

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

/// A host whose answers a test sets; it keeps what it was asked.
struct FakeHost {
    platform: &'static str,
    bubblewrap: fn() -> Option<String>,
    problem: fn(&str) -> Result<Option<String>>,
    offer: fn() -> Result<Option<FeedbackVerifyIsolation>>,
    problems: RefCell<Vec<String>>,
    offers: RefCell<Vec<Vec<String>>>,
    scratch: RefCell<Vec<Vec<String>>>,
}

impl Default for FakeHost {
    fn default() -> Self {
        FakeHost {
            platform: "linux",
            bubblewrap: || Some("/usr/bin/bwrap".to_owned()),
            problem: |_| Ok(None),
            offer: || Ok(Some(isolation())),
            problems: RefCell::default(),
            offers: RefCell::default(),
            scratch: RefCell::default(),
        }
    }
}

#[async_trait(?Send)]
impl FeedbackSealedVerifyHost for FakeHost {
    fn platform(&self) -> &str {
        self.platform
    }

    fn bubblewrap(&self) -> Option<String> {
        (self.bubblewrap)()
    }

    async fn toolchain_problem(&self, path: &str) -> Result<Option<String>> {
        self.problems.borrow_mut().push(path.to_owned());
        (self.problem)(path)
    }

    async fn offer(&self, toolchain: &[String], scratch: &[String]) -> Result<Option<FeedbackVerifyIsolation>> {
        self.offers.borrow_mut().push(toolchain.to_vec());
        self.scratch.borrow_mut().push(scratch.to_vec());
        (self.offer)()
    }
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|&value| value.to_owned()).collect()
}

fn set(toolchain: &[&str]) -> FeedbackTriggersConfig {
    FeedbackTriggersConfig {
        verify_isolation: Some(FeedbackTriggersConfigVerifyIsolation {
            toolchain: strings(toolchain),
            scratch: None,
        }),
    }
}

#[tokio::test(flavor = "local")]
async fn asks_the_host_nothing_while_the_setting_is_absent() {
    let host = FakeHost {
        bubblewrap: || panic!("the host was asked"),
        ..FakeHost::default()
    };
    let absent = (FeedbackSealedVerify::Absent, None);
    assert_eq!(feedback_sealed_verify(None, &host).await, absent);
    let empty = FeedbackTriggersConfig::default();
    assert_eq!(feedback_sealed_verify(Some(&empty), &host).await, absent);
    assert!(host.offers.borrow().is_empty() && host.problems.borrow().is_empty());
}

#[tokio::test(flavor = "local")]
async fn is_available_only_with_the_hosts_own_answer_given_the_toolchain_as_set() {
    let host = FakeHost::default();
    let available = FeedbackSealedVerify::Available {
        toolchain: strings(&["/opt/node"]),
        scratch: Vec::new(),
        bubblewrap: "/usr/bin/bwrap".to_owned(),
        version: "bubblewrap 0.9.0".to_owned(),
    };
    assert_eq!(
        feedback_sealed_verify(Some(&set(&["/opt/node"])), &host).await,
        (available, Some(isolation()))
    );
    assert_eq!(*host.offers.borrow(), [strings(&["/opt/node"])]);
    assert_eq!(*host.scratch.borrow(), [Vec::<String>::new()]);
}

#[tokio::test(flavor = "local")]
async fn asks_the_host_for_the_scratch_directories_set_and_says_them_either_way() {
    let vite = strings(&["node_modules/.vite-temp"]);
    let mut settings = set(&["/opt/node"]);
    settings.verify_isolation.as_mut().unwrap().scratch = Some(vite.clone());
    let offers: [fn() -> Result<Option<FeedbackVerifyIsolation>>; 2] = [|| Ok(Some(isolation())), || Ok(None)];
    for offer in offers {
        let host = FakeHost {
            offer,
            ..FakeHost::default()
        };
        let (status, isolation) = feedback_sealed_verify(Some(&settings), &host).await;
        assert_eq!(*host.scratch.borrow(), std::slice::from_ref(&vite));
        match status {
            FeedbackSealedVerify::Available { scratch, .. } => {
                assert_eq!((scratch, isolation.is_some()), (vite.clone(), true))
            }
            FeedbackSealedVerify::Unavailable { scratch, .. } => assert_eq!((scratch, isolation), (vite.clone(), None)),
            FeedbackSealedVerify::Absent => panic!("the setting is there"),
        }
    }
}

#[tokio::test(flavor = "local")]
async fn is_unavailable_with_why_and_no_isolation_on_any_other_answer() {
    let host = FakeHost::default;
    let cases = [
        (
            FakeHost {
                platform: "darwin",
                ..host()
            },
            "this host is not Linux (darwin)",
        ),
        (
            FakeHost {
                bubblewrap: || None,
                ..host()
            },
            "no bubblewrap the system installed (owned by root, not writable by others)",
        ),
        (
            FakeHost {
                problem: |path| Ok(Some(format!("{path} is, or holds, /opt whole"))),
                ..host()
            },
            "the toolchain is refused: /opt/node is, or holds, /opt whole",
        ),
        (
            FakeHost {
                offer: || Ok(None),
                ..host()
            },
            "bubblewrap's probe did not show the isolation a verify command needs (no namespace could be made, or \
             its mounts or network were not exactly a verify command's)",
        ),
        (
            FakeHost {
                offer: || Err(OrreryError::plain("spawn EACCES")),
                ..host()
            },
            "the host could not be asked: spawn EACCES",
        ),
        (
            FakeHost {
                problem: |_| Err(OrreryError::plain("EIO")),
                ..host()
            },
            "the host could not be asked: EIO",
        ),
    ];
    for (host, reason) in cases {
        let unavailable = FeedbackSealedVerify::Unavailable {
            toolchain: strings(&["/opt/node"]),
            scratch: Vec::new(),
            reason: reason.to_owned(),
        };
        assert_eq!(
            feedback_sealed_verify(Some(&set(&["/opt/node"])), &host).await,
            (unavailable, None)
        );
    }
    // The checks that say why never make it available: only the host's answer does.
    let host = FakeHost {
        offer: || Ok(None),
        ..host()
    };
    let (status, _) = feedback_sealed_verify(Some(&set(&[])), &host).await;
    assert!(matches!(status, FeedbackSealedVerify::Unavailable { .. }), "{status:?}");
    assert_eq!(*host.offers.borrow(), [Vec::<String>::new()]);
}

#[tokio::test(flavor = "local")]
async fn refuses_at_the_host_what_the_configuration_refuses_from_its_spelling() {
    for path in [
        "/opt",
        "/etc",
        "/etc/node",
        "/home/alice",
        "/root/.nvm",
        "/usr",
        "/tmp/node",
        "/var/x",
    ] {
        let config = |toolchain: &str| {
            let config = json!({ "feedbackTriggers": { "verifyIsolation": { "toolchain": [toolchain] } } });
            OrreryConfig::parse(&config)
        };
        config("/opt/node").unwrap();
        assert!(config(path).is_err(), "{path}");
        assert!(feedback_toolchain_problem(path).await.unwrap().is_some(), "{path}");
    }
    // And more where it runs: the daemon's own home, a path that is not a real directory.
    let missing = orrery_base::node_path::join(&[&os::tmpdir(), "orrery-no-such-toolchain"]);
    for path in [os::homedir().unwrap(), missing] {
        let (status, isolation) = feedback_sealed_verify(Some(&set(&[&path])), &SystemSealedVerifyHost).await;
        assert_eq!(isolation, None, "{path}");
        assert!(matches!(status, FeedbackSealedVerify::Unavailable { .. }), "{path}");
    }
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
async fn set_with_the_toolchain_of_the_systems_node_it_is_available_on_this_systems_bubblewrap() {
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
    let (status, isolation) = feedback_sealed_verify(Some(&set(&[&toolchain])), &SystemSealedVerifyHost).await;
    let FeedbackSealedVerify::Available {
        toolchain: given,
        version,
        ..
    } = status
    else {
        panic!("{status:?}");
    };
    assert_eq!(given, [&*toolchain]);
    assert!(regexp!("^bubblewrap ").test(&version), "{version}");
    let roots = isolation.unwrap().host_roots;
    assert!(roots.iter().any(|root| root.path == toolchain), "{roots:?}");
}
