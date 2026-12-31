//! Sessions over the stand-in. The image their `claude` runs is Node's, so a pair pinned to Node's digest
//! stands in for the real pin.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use orrery_base::{AbortController, AbortSignal, ErrorCode, LogLevel, OrreryError, json};
use orrery_claude::attestation::*;
use orrery_claude::session::{Attest, ClaudeSdkSessionAttestation, ClaudeSdkSessionOptions};
use orrery_contracts::acp::StopReason;
use orrery_testkit::{Lines, until};
use pretty_assertions::assert_eq;

use super::linux::{digest, pair};
use crate::mcp::{local_host, server, server_log};
use crate::stand::{Stand, stand, turn};
use crate::support::alive;

const LOG: &str = "claude.log";

/// The digest of the Node that runs the stand-in.
static NODE: LazyLock<String> = LazyLock::new(|| {
    let asked = std::process::Command::new("node")
        .args(["-p", "process.execPath"])
        .output();
    let path = String::from_utf8(asked.unwrap().stdout).unwrap();
    digest(std::fs::canonicalize(path.trim_end()).unwrap())
});

fn verified() -> ClaudeSdkRuntimeAttestation {
    ClaudeSdkRuntimeAttestation::Verified {
        claude_code: "2.1.357".to_owned(),
        sha256: NODE.clone(),
    }
}

fn claude_log(s: &Stand) -> String {
    std::fs::read_to_string(s.dir.join(LOG)).unwrap()
}

type Results = Rc<RefCell<Vec<ClaudeSdkRuntimeAttestation>>>;

/// An attestation against `pairs`, and what it says of the session's `claude`.
fn against(required: bool, pairs: Vec<ClaudeSdkVerifiedPair>) -> (ClaudeSdkSessionAttestation, Results) {
    let results = Results::default();
    let told = results.clone();
    let attestation = ClaudeSdkSessionAttestation {
        required,
        pairs: Some(pairs),
        on_result: Some(Rc::new(move |result| told.borrow_mut().push(result.clone()))),
        attest: None,
    };
    (attestation, results)
}

#[test]
fn opens_a_required_one_whose_image_is_the_pinned_one_and_runs_a_turn() {
    stand(async |s| {
        let (attestation, results) = against(true, vec![pair("2.1.357", &NODE)]);
        let session = s.open_with(&[], |o| o.runtime_attestation = attestation).await;
        assert_eq!(*results.borrow(), [verified()]);
        assert_eq!(turn(&session, "hello").await.unwrap().stop_reason, StopReason::EndTurn);
    });
}

#[test]
fn refuses_a_required_one_that_is_not_verified_before_any_work_and_leaves_no_process_behind() {
    stand(async |s| {
        let (attestation, _) = against(true, vec![pair("2.1.000", &NODE)]);
        let env = [("STAND_IN_LOG", &*s.dir.join(LOG))];
        let error = s.refused(&env, |o| o.runtime_attestation = attestation).await;
        assert!(error.is(ErrorCode::NotSupported), "{error:?}");
        let (_, why) = error.message().split_once("not one Orrery verified: ").unwrap();
        assert!(
            why.starts_with("Claude Code 2.1.357 ") && why.contains(" is not a pair"),
            "{why}"
        );
        let log = claude_log(s);
        assert!(log.contains(r#""subtype":"initialize""#), "{log}");
        assert!(!log.contains(r#""type":"user""#), "{log}");
        let pid = s.logged(LOG, "pid")[0].as_i64().unwrap();
        assert!(!alive(pid.try_into().unwrap()));
    });
}

#[test]
fn only_logs_one_that_is_not_verified_when_not_required() {
    stand(async |s| {
        let (attestation, results) = against(false, Vec::new());
        let lines = Lines::new();
        let session = s
            .open_with(&[], |o| {
                o.runtime_attestation = attestation;
                o.logger = lines.clone();
            })
            .await;
        // Not waited for: the session opens and runs while the image is read.
        assert_eq!(turn(&session, "hello").await.unwrap().stop_reason, StopReason::EndTurn);
        until(|| !results.borrow().is_empty()).await;
        let results = results.take();
        let [ClaudeSdkRuntimeAttestation::Unverified { sha256, .. }] = &results[..] else {
            panic!("{results:?}");
        };
        assert_eq!(sha256.as_ref(), Some(&*NODE));
        let said = "the Claude Code this session runs is not one Orrery verified";
        until(|| lines.at(LogLevel::Warn).iter().any(|line| line == said)).await;
    });
}

#[test]
fn never_runs_or_believes_a_path_the_cli_reports_about_itself() {
    stand(async |s| {
        let marker = s.dir.join("claimed-ran");
        let claimed = s.dir.script("claimed-claude", &format!("touch \"{marker}\""));
        let (attestation, results) = against(true, vec![pair("2.1.357", &NODE)]);
        // The CLI names another program in its process title, its initialize answer and its init message.
        let env = [("STAND_IN_CLAIM", &*claimed)];
        let session = s.open_with(&env, |o| o.runtime_attestation = attestation).await;
        assert_eq!(turn(&session, "hello").await.unwrap().stop_reason, StopReason::EndTurn);
        session.close().await.unwrap();
        // What was hashed is what the kernel runs for Orrery's child, not what the child said.
        assert_eq!(*results.borrow(), [verified()]);
        assert!(!Path::new(&marker).exists());
    });
}

/// #1318 review: one deadline and one cancellation for the whole open.
mod stays_bounded {
    use pretty_assertions::assert_eq;

    use super::*;

    /// What an open that must be attested by `attest` fails with. Claude lists its server's tools as it starts:
    /// nothing may serve that before admission.
    async fn refused(s: &Stand, attest: Attest, change: impl FnOnce(&mut ClaudeSdkSessionOptions)) -> OrreryError {
        const SERVER: &str =
            r#"require("node:fs").appendFileSync(process.env.SERVER_LOG, "started\n"); process.stdin.resume();"#;
        let log = s.dir.join(LOG);
        let env = [("STAND_IN_LOG", &*log), ("STAND_IN_MCP_EARLY", "tools")];
        s.refused(&env, |o| {
            o.host = Some(local_host());
            o.mcp_servers = vec![server(s, "tools", SERVER, &[])];
            // Claude Code has to answer within it, and here the adapter starts first.
            o.startup_timeout_ms = 3_000;
            o.exit_grace_ms = 1_000;
            o.runtime_attestation = ClaudeSdkSessionAttestation {
                required: true,
                attest: Some(attest),
                ..ClaudeSdkSessionAttestation::default()
            };
            change(o);
        })
        .await
    }

    #[track_caller]
    fn never_started(s: &Stand) {
        assert_eq!(server_log(s), "");
        let log = claude_log(s);
        assert!(!log.contains(r#""type":"user""#), "{log}");
    }

    #[test]
    fn times_a_stalled_image_read_out_with_the_opens_own_deadline_and_starts_nothing() {
        stand(async |s| {
            let stopped: Rc<RefCell<Option<AbortSignal>>> = Rc::default();
            let given = stopped.clone();
            let attest: Attest = Rc::new(move |asked| {
                given.replace(asked.signal);
                Box::pin(std::future::pending())
            });
            let started = Instant::now();
            let error = refused(s, attest, |_| {}).await;
            assert!(error.is(ErrorCode::AgentTransport), "{error:?}");
            assert_eq!(error.detail("startup"), Some(&json!("timeout")));
            assert!(started.elapsed() < Duration::from_secs(5));
            assert!(stopped.borrow().as_ref().is_some_and(AbortSignal::aborted));
            never_started(s);
        });
    }

    #[test]
    fn is_cancelled_during_the_image_read() {
        stand(async |s| {
            let cancel = Rc::new(AbortController::new());
            let signal = cancel.signal();
            let attest: Attest = Rc::new(move |_| {
                let cancel = cancel.clone();
                Box::pin(async move {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    cancel.abort_default();
                    std::future::pending().await
                })
            });
            let error = refused(s, attest, |o| o.signal = signal).await;
            assert!(error.is(ErrorCode::Cancelled), "{error:?}");
            never_started(s);
        });
    }

    #[test]
    fn refuses_a_child_that_exited_while_it_was_checked_even_if_the_check_verified() {
        stand(async |s| {
            let attest: Attest = Rc::new(|asked| {
                Box::pin(async move {
                    let pid = asked.pid.unwrap().try_into().unwrap();
                    orrery_sys::process::kill(pid, 9).unwrap();
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    verified()
                })
            });
            let error = refused(s, attest, |_| {}).await;
            assert!(error.message().contains("exited"), "{error:?}");
            never_started(s);
        });
    }

    #[test]
    fn refuses_an_unverified_child_and_retires_the_mcp_listing_it_sent_while_starting() {
        stand(async |s| {
            let attest: Attest = Rc::new(|_| {
                Box::pin(std::future::ready(ClaudeSdkRuntimeAttestation::Unverified {
                    reason: "synthetic".to_owned(),
                    sha256: None,
                }))
            });
            let error = refused(s, attest, |_| {}).await;
            assert!(error.is(ErrorCode::NotSupported), "{error:?}");
            never_started(s);
        });
    }
}
