//! Which Claude Code a session runs (#1124): Orrery hashes the image of its own `claude` child and
//! compares it with the digest pinned for this SDK version and the Claude Code version its
//! preflight read. From packages/agents/test/claude-sdk-attestation-1124.test.ts.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{AbortController, AbortSignal, ErrorCode, OrreryError, Promise, Resolver, json};
use orrery_claude::attestation::*;
use orrery_claude::launch::*;
use orrery_contracts::agents::AgentSpec;
use orrery_js::json::parse;
use orrery_sys::crypto::sha256_hex;
use orrery_testkit::until;
use pretty_assertions::assert_eq;

use crate::support::{TempDir, agent, chmod, env, repository, run};

fn pair(claude_code: &str, digest: &str) -> ClaudeSdkVerifiedPair {
    ClaudeSdkVerifiedPair {
        sdk: CLAUDE_AGENT_SDK_VERSION.to_owned(),
        claude_code: claude_code.to_owned(),
        images: [(
            format!("{}-{}", orrery_sys::os::PLATFORM, orrery_sys::os::ARCH),
            digest.to_owned(),
        )]
        .into(),
    }
}

fn digest(path: impl AsRef<Path>) -> String {
    sha256_hex(std::fs::read(path).unwrap())
}

#[test]
fn pins_the_sdk_version_the_adapter_depends_on() {
    let read = |path: &str| std::fs::read_to_string(repository().join(path)).unwrap();
    let package = parse(&read("packages/agents/package.json")).unwrap();
    assert_eq!(
        package["dependencies"]["@anthropic-ai/claude-agent-sdk"],
        CLAUDE_AGENT_SDK_VERSION
    );
    // The acceptance workflow installs a pinned Claude Code, and asserts it attests.
    let workflow = read(".github/workflows/claude-sdk-acceptance.yml");
    let installed = workflow
        .lines()
        .find_map(|line| line.trim().strip_prefix("CLAUDE_CODE_VERSION: "))
        .unwrap();
    assert!(CLAUDE_SDK_VERIFIED_PAIRS.iter().any(|p| p.claude_code == installed));
    // Every pinned pair names this SDK, and Linux x64 at least; and they are the TypeScript's own.
    let typescript = read("packages/agents/src/claude-sdk/attestation.ts");
    for pair in CLAUDE_SDK_VERIFIED_PAIRS.iter() {
        assert_eq!(pair.sdk, CLAUDE_AGENT_SDK_VERSION);
        let image = &pair.images["linux-x64"];
        assert!(image.len() == 64 && typescript.contains(&format!("\"linux-x64\": \"{image}\"")));
    }
}

#[cfg(target_os = "linux")]
mod own_child {
    use pretty_assertions::assert_eq;

    use super::*;

    struct Child(std::process::Child, String);

    impl Child {
        fn new() -> Self {
            let sleep = ["/usr/bin/sleep", "/bin/sleep"]
                .into_iter()
                .find(|file| Path::new(file).exists())
                .unwrap();
            let child = std::process::Command::new(sleep).arg("30").spawn().unwrap();
            let image = std::fs::canonicalize(sleep).unwrap();
            // The kernel's link names the program only once the child has exec'd.
            let exe = format!("/proc/{}/exe", child.id());
            while std::fs::read_link(&exe).ok().as_ref() != Some(&image) {
                std::thread::sleep(Duration::from_millis(1));
            }
            Child(child, digest(image))
        }
    }

    impl Drop for Child {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn options(pid: Option<u32>, version: Option<&str>, pair: ClaudeSdkVerifiedPair) -> AttestClaudeSdkRuntimeOptions {
        AttestClaudeSdkRuntimeOptions {
            pid,
            claude_code_version: version.map(str::to_owned),
            against: AttestAgainst {
                pairs: Some(vec![pair]),
                ..AttestAgainst::default()
            },
            ..AttestClaudeSdkRuntimeOptions::default()
        }
    }

    async fn reason(options: AttestClaudeSdkRuntimeOptions) -> String {
        match attest_claude_sdk_runtime(options).await {
            ClaudeSdkRuntimeAttestation::Unverified { reason, .. } => reason,
            verified => panic!("{verified:?}"),
        }
    }

    #[test]
    fn verifies_the_image_its_child_runs_against_the_pair_for_its_version() {
        run(async {
            let child = Child::new();
            let o = options(Some(child.0.id()), Some("2.1.357"), pair("2.1.357", &child.1));
            assert_eq!(
                attest_claude_sdk_runtime(o).await,
                ClaudeSdkRuntimeAttestation::Verified {
                    claude_code: "2.1.357".to_owned(),
                    sha256: child.1.clone(),
                }
            );
        });
    }

    #[test]
    fn does_not_verify_another_image_an_unpinned_or_unknown_version_or_another_platform() {
        run(async {
            let child = Child::new();
            let pid = Some(child.0.id());
            let own = || pair("2.1.357", &child.1);
            let other = options(pid, Some("2.1.357"), pair("2.1.357", &"0".repeat(64)));
            assert!(
                reason(other)
                    .await
                    .contains("image it runs is not the one Orrery verified")
            );
            let unpinned = options(pid, Some("2.1.999"), own());
            assert!(
                reason(unpinned)
                    .await
                    .starts_with("Claude Code 2.1.999 with Claude Agent SDK")
            );
            assert_eq!(reason(options(pid, None, own())).await, "its version is unknown");
            let mut old_sdk = options(pid, Some("2.1.357"), own());
            old_sdk.against.sdk_version = Some("0.0.1".to_owned());
            assert!(reason(old_sdk).await.contains("is not a pair"));
            let mut elsewhere = options(pid, Some("2.1.357"), own());
            elsewhere.against.platform = Some("darwin".to_owned());
            assert!(reason(elsewhere).await.contains("does not attest"));
            let mut stopped = options(pid, Some("2.1.357"), own());
            stopped.signal = Some(AbortSignal::aborted_with(OrreryError::plain("enough")));
            assert!(reason(stopped).await.contains("the check was stopped"));
        });
    }

    #[test]
    fn does_not_verify_a_process_that_is_not_its_own_child_or_none() {
        run(async {
            let child = Child::new();
            let own = || pair("2.1.357", &child.1);
            let myself = options(Some(std::process::id()), Some("2.1.357"), own());
            assert!(reason(myself).await.contains("no longer its child"));
            assert!(
                reason(options(None, Some("2.1.357"), own()))
                    .await
                    .contains("not known")
            );
            let gone = child.0.id();
            let own = own();
            drop(child);
            assert!(
                reason(options(Some(gone), Some("2.1.357"), own))
                    .await
                    .contains("no longer its child")
            );
        });
    }
}

#[cfg(target_os = "linux")]
mod before_anything_runs {
    use pretty_assertions::assert_eq;

    use super::*;

    struct Shim {
        dir: TempDir,
        claude: String,
        /// Where the shim writes the environment it ran with.
        ran: String,
        digest: String,
    }

    impl Shim {
        fn new() -> Self {
            let dir = TempDir::new();
            let ran = dir.join("ran-env");
            let claude = dir.script(
                "claude",
                &format!(
                    "env >> \"{ran}\"\nif [ \"$1\" = \"--version\" ]; then echo \"2.1.357 (Claude Code)\"; exit 0; fi\n\
                     echo '{{\"loggedIn\":true,\"authMethod\":\"api_key\",\"apiProvider\":\"firstParty\"}}'"
                ),
            );
            let digest = digest(&claude);
            Shim {
                dir,
                claude,
                ran,
                digest,
            }
        }

        fn agent(&self) -> AgentSpec {
            agent(json!({
                "id": "claude",
                "command": self.claude,
                "env": { "ANTHROPIC_API_KEY": "sk-orrery-1124-credential" },
            }))
        }

        fn images(&self) -> String {
            self.dir.join("images")
        }

        fn verify(&self, pair: ClaudeSdkVerifiedPair) -> VerifyInstall {
            require_verified_claude_sdk_install("claude", Some(vec![pair]), Some(self.images()))
        }

        async fn preflight(&self, verify: VerifyInstall) -> Result<ClaudeSdkPreflight, OrreryError> {
            self.preflight_with(verify, 120_000, None).await
        }

        async fn preflight_with(
            &self,
            verify: VerifyInstall,
            verify_timeout_ms: i64,
            signal: Option<AbortSignal>,
        ) -> Result<ClaudeSdkPreflight, OrreryError> {
            claude_sdk_preflight(ClaudeSdkPreflightOptions {
                base_env: env([("PATH", "/usr/bin:/bin")]),
                verify_install: Some(verify),
                verify_timeout_ms,
                signal,
                ..ClaudeSdkPreflightOptions::new(&self.agent(), self.dir.path())
            })
            .await
        }

        fn ran(&self) -> bool {
            Path::new(&self.ran).exists()
        }
    }

    fn mode(path: &str) -> u32 {
        orrery_sys::fs::sync::stat(path).unwrap().mode & 0o777
    }

    #[test]
    fn never_runs_an_unverified_candidate_so_it_never_receives_the_credentials() {
        run(async {
            let shim = Shim::new();
            let error = shim
                .preflight(shim.verify(pair("2.1.357", &"0".repeat(64))))
                .await
                .unwrap_err();
            assert!(error.is(ErrorCode::NotSupported));
            assert!(error.message().contains("refuses to run it at all"));
            assert!(!shim.ran());
        });
    }

    #[test]
    fn runs_a_pinned_one_which_must_then_report_the_pinned_version() {
        run(async {
            let shim = Shim::new();
            let ok = shim
                .preflight(shim.verify(pair("2.1.357", &shim.digest)))
                .await
                .unwrap();
            assert_eq!(ok.probe.version, "2.1.357");
            // What ran is Orrery's own read-only copy of the bytes it checked, not the install path.
            let kept = format!("{}/{}", shim.images(), shim.digest);
            assert_eq!(ok.executable, format!("{kept}/claude"));
            assert_eq!(
                (mode(&ok.executable), mode(&kept), mode(&shim.images())),
                (0o500, 0o500, 0o700)
            );
            let seen = std::fs::read_to_string(&shim.ran).unwrap();
            assert!(seen.contains("ANTHROPIC_API_KEY=sk-orrery-1124-credential"));
            let mismatch = shim
                .preflight(shim.verify(pair("2.1.000", &shim.digest)))
                .await
                .unwrap_err();
            assert!(mismatch.is(ErrorCode::NotSupported));
            assert!(
                mismatch
                    .message()
                    .contains("verified for Claude Code 2.1.000, but it reports 2.1.357")
            );
        });
    }

    #[test]
    fn refuses_a_candidate_that_is_not_a_regular_file_without_blocking_on_it() {
        run(async {
            let shim = Shim::new();
            let check = shim.verify(pair("2.1.357", &shim.digest));
            let refused = async |path: &str| {
                let error = check(path.to_owned(), AbortSignal::never()).await.unwrap_err();
                assert!(error.is(ErrorCode::NotSupported));
                assert!(error.message().contains("not a regular file"), "{}", error.message());
            };
            refused(shim.dir.path()).await;
            // An ordinary open of a FIFO with no writer would wait forever.
            let fifo = shim.dir.join("fifo");
            assert!(
                std::process::Command::new("mkfifo")
                    .arg(&fifo)
                    .status()
                    .unwrap()
                    .success()
            );
            refused(&fifo).await;
        });
    }

    #[test]
    fn hashes_a_kept_copy_again_before_reusing_it_and_replaces_one_that_no_longer_matches() {
        run(async {
            let shim = Shim::new();
            let verify = shim.verify(pair("2.1.357", &shim.digest));
            let first = shim.preflight(verify.clone()).await.unwrap();
            let written = |path: &str| orrery_sys::fs::sync::stat(path).unwrap().ino;
            let kept = written(&first.executable);
            assert_eq!(
                shim.preflight(verify.clone()).await.unwrap().executable,
                first.executable
            );
            assert_eq!(written(&first.executable), kept, "a copy that matches is used as it is");
            std::fs::remove_file(&shim.ran).unwrap();
            // The kept copy changes to other bytes of the same length, still read-only and Orrery's own.
            let tampered = shim.dir.join("tampered-ran");
            let original = std::fs::read(&first.executable).unwrap();
            let mut other = format!("#!/bin/sh\nenv >> \"{tampered}\"\necho \"2.1.357 (Claude Code)\"\n#").into_bytes();
            other.resize(original.len() - 1, b'x');
            other.push(b'\n');
            let kept = format!("{}/{}", shim.images(), shim.digest);
            chmod(&kept, 0o700);
            chmod(&first.executable, 0o700);
            std::fs::write(&first.executable, other).unwrap();
            chmod(&first.executable, 0o500);
            chmod(&kept, 0o500);

            let second = shim.preflight(verify).await.unwrap();
            assert_eq!(second.executable, first.executable);
            assert!(!Path::new(&tampered).exists());
            assert!(shim.ran());
            assert_eq!(digest(&second.executable), shim.digest);
            let left: Vec<_> = std::fs::read_dir(shim.images()).unwrap().collect();
            assert_eq!(left.len(), 1, "no half-made copy stays behind");
        });
    }

    #[test]
    fn runs_the_bytes_it_checked_even_when_the_install_is_replaced_right_after() {
        run(async {
            let shim = Shim::new();
            let swapped = shim.dir.join("swapped-ran");
            let check = shim.verify(pair("2.1.357", &shim.digest));
            let (claude, marker) = (shim.claude.clone(), swapped.clone());
            let verify: VerifyInstall = Rc::new(move |executable, signal| {
                let (check, claude, marker) = (check(executable, signal), claude.clone(), marker.clone());
                Box::pin(async move {
                    let result = check.await;
                    // An update (or anything else) replaces the file between the check and the probes.
                    std::fs::remove_file(&claude).unwrap();
                    std::fs::write(
                        &claude,
                        format!("#!/bin/sh\nenv >> \"{marker}\"\necho \"2.1.357 (Claude Code)\"\n"),
                    )
                    .unwrap();
                    chmod(&claude, 0o755);
                    result
                })
            });
            let ok = shim.preflight(verify).await.unwrap();
            assert_ne!(ok.executable, shim.claude);
            assert!(shim.ran());
            assert!(!Path::new(&swapped).exists());
        });
    }

    #[test]
    fn keeps_the_check_inside_a_deadline_and_the_cancellation_and_never_probes_after_either() {
        run(async {
            let shim = Shim::new();
            type Late = Resolver<Result<Option<VerifiedInstall>, OrreryError>>;
            let late: Rc<RefCell<Vec<(AbortSignal, Late)>>> = Rc::default();
            let stalled: VerifyInstall = Rc::new({
                let late = late.clone();
                move |_, signal| {
                    let (answer, resolver) = Promise::with_resolver();
                    late.borrow_mut().push((signal, resolver));
                    Box::pin(answer)
                }
            });
            let timed_out = shim.preflight_with(stalled.clone(), 50, None).await.unwrap_err();
            assert!(timed_out.is(ErrorCode::AgentTransport));
            assert_eq!(timed_out.detail("reason"), Some(&json!("verify-timeout")));
            assert!(late.borrow()[0].0.aborted());

            let cancel = AbortController::new();
            let (pending, ()) = tokio::join!(
                shim.preflight_with(stalled.clone(), 120_000, Some(cancel.signal())),
                async {
                    until(|| late.borrow().len() == 2).await;
                    cancel.abort_default();
                }
            );
            assert!(pending.unwrap_err().is(ErrorCode::Cancelled));
            assert!(late.borrow()[1].0.aborted());

            // Already cancelled: the check is not even started.
            let called = Rc::new(Cell::new(false));
            let verify: VerifyInstall = Rc::new({
                let called = called.clone();
                move |_, _| {
                    called.set(true);
                    Box::pin(async { Ok(None) })
                }
            });
            let before = shim.preflight_with(verify, 120_000, Some(cancel.signal())).await;
            assert!(before.unwrap_err().is(ErrorCode::Cancelled));
            assert!(!called.get());

            // The stalled checks now answer "verified": nothing is started from that.
            for (_, answer) in late.borrow().iter() {
                answer.resolve(Ok(Some(VerifiedInstall {
                    claude_code: "2.1.357".to_owned(),
                    executable: None,
                })));
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert!(!shim.ran());
        });
    }

    #[test]
    fn reports_a_check_stopped_while_it_reads_the_file() {
        run(async {
            let shim = Shim::new();
            // Longer than one read, so the stop comes in the middle of it.
            let large = shim.dir.join("large");
            std::fs::File::create(&large).unwrap().set_len(3 << 30).unwrap();
            let stop = AbortController::new();
            let signal = stop.signal();
            let (checked, ()) = tokio::join!(
                check_claude_sdk_install(CheckClaudeSdkInstallOptions {
                    executable: large,
                    signal: Some(signal),
                    ..CheckClaudeSdkInstallOptions::default()
                }),
                async {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    stop.abort_default();
                }
            );
            match checked.unwrap() {
                ClaudeSdkInstallCheck::Unverified { reason, .. } => assert!(reason.contains("the check was stopped")),
                verified => panic!("{verified:?}"),
            }
        });
    }
}

#[test]
fn keeps_its_copies_in_the_persons_cache() {
    let dir = |cache: Option<&str>| claude_sdk_image_dir(|_| cache.map(str::to_owned)).unwrap();
    assert_eq!(dir(Some("/cache")), "/cache/orrery/claude-code");
    let home = orrery_sys::os::homedir().unwrap();
    for cache in [None, Some("relative"), Some("")] {
        assert_eq!(dir(cache), format!("{home}/.cache/orrery/claude-code"));
    }
}
