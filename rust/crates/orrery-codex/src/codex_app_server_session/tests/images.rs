//! The Codex image Orrery starts (#1162).

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::child_process::ProcessExit;
use orrery_base::{AbortSignal, LocalBoxFuture, LogLevel, Promise};
use orrery_guards::codex_image::{ImageIdentity, SealedInstall};
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::codex_app_server_session::options::{
    CodexImageCheck, CodexInstallSealCheck, CodexPackageCheck, CodexPackageCheckAsk,
};
use crate::codex_config_fixture::{pinned_image, sealed_at};
use crate::codex_session_fixture::*;

fn other_image() -> ImageIdentity {
    ImageIdentity {
        sha256: "0".repeat(64),
        ..pinned_image()
    }
}

/// The program the agent names, as Orrery resolves it.
fn command() -> String {
    let program = std::env::current_exe().and_then(std::fs::canonicalize).unwrap();
    program.to_str().unwrap().to_owned()
}

/// An image check that keeps what it was asked about.
fn image_check<A: Clone + 'static>(
    asked: &Seen<A>,
    found: Result<ImageIdentity, String>,
) -> Option<CodexImageCheck<A>> {
    let asked = asked.clone();
    Some(Rc::new(move |about| {
        asked.push(about);
        let found = found.clone();
        Box::pin(async move { found })
    }))
}

/// A package check that keeps what it was asked about.
fn package_check(asked: &Seen<CodexPackageCheckAsk>, problem: Option<&str>) -> Option<CodexPackageCheck> {
    let (asked, problem) = (asked.clone(), problem.map(str::to_owned));
    Some(Rc::new(move |about| {
        asked.push(about);
        let problem = problem.clone();
        Box::pin(async move { Ok(problem) })
    }))
}

#[test]
fn refuses_a_machine_with_no_verified_build_before_anything_starts() {
    local(async {
        let t = scripted(base());
        let error = failure(open(&t, |o| o.overrides.image_target = Some("win32-x64".to_owned())).await);
        assert_contains(
            error.message(),
            "Orrery has no verified Codex build for win32-x64. Orrery does not start this session.",
        );
        assert_has(
            &error_json(&error),
            json!({
                "code": "NOT_SUPPORTED",
                "details": { "reason": "codex-image-unverified", "platform": "win32-x64" },
            }),
        );
        assert!(t.spawns().is_empty());
    });
}

#[test]
fn checks_the_file_before_starting_it_another_build_is_never_started_and_no_secret_is_read_for_it() {
    local(async {
        let t = scripted(base());
        let (files, images) = (Seen::new(), Seen::new());
        let refused = open(&t, |o| {
            o.overrides.image_file = image_check(&files, Ok(other_image()));
            o.overrides.image_digest = image_check(&images, Ok(pinned_image()));
        });
        let error = failure(refused.await);
        // The resolved file itself (here the test's own binary) is what is checked.
        assert_eq!(files.all(), [command()]);
        assert_contains(
            error.message(),
            "the Codex at its command is not a build Orrery verified",
        );
        assert_contains(error.message(), "Orrery verified Codex 0.171.0 for linux-x64");
        assert_has(
            &error_json(&error),
            json!({
                "code": "NOT_SUPPORTED",
                "details": {
                    "reason": "codex-image-unverified",
                    "platform": "linux-x64",
                    "sha256": other_image().sha256,
                },
            }),
        );
        // Not launched: the host, which reads and delivers the secrets as it starts the process,
        // was never asked to, and there is no process to attest.
        assert!(t.spawns().is_empty());
        assert!(images.is_empty());
    });
}

#[test]
fn refuses_a_file_it_cannot_check_without_starting_it() {
    local(async {
        let t = scripted(base());
        let changed = Err("it changed while Orrery read it".to_owned());
        let error = failure(open(&t, |o| o.overrides.image_file = image_check(&Seen::new(), changed)).await);
        assert_contains(
            error.message(),
            "Orrery could not check the Codex at its command before starting it: it changed",
        );
        assert!(t.spawns().is_empty());
    });
}

#[test]
fn checks_the_package_and_codexs_path_bubblewrap_for_the_verified_version_and_starts_nothing_when_they_fail() {
    local(async {
        let t = scripted(base());
        let asked = Seen::new();
        let problem = "the package's codex-resources/bwrap is not the file Orrery verified for Codex 0.171.0";
        let error = failure(open(&t, |o| o.overrides.package_check = package_check(&asked, Some(problem))).await);
        assert_eq!(asked.len(), 1);
        let about = asked.at(0);
        assert_eq!((about.command, about.version.as_str()), (command(), "0.171.0"));
        assert_eq!(about.path, std::env::var("PATH").ok());
        assert_contains(
            error.message(),
            &format!("{problem}. Orrery verified Codex 0.171.0 for linux-x64. Orrery does not start this session."),
        );
        assert_has(
            &error_json(&error),
            json!({
                "code": "NOT_SUPPORTED",
                "details": { "reason": "codex-image-unverified", "check": "codex-package" },
            }),
        );
        assert!(t.spawns().is_empty());
    });
}

/// A sealed start (#1286).
mod sealed_start {
    use orrery_testkit::Lines;
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::codex_app_server_session::options::CodexLaunchSeal;

    const UNSEALED: &str = "/home/you, on the way to /home/you/codex/bin/codex, is not root's alone (owned by root and \
                            writable by no one else)";

    fn seal(
        check: impl Fn(String, AbortSignal) -> Result<SealedInstall, String> + 'static,
    ) -> Option<CodexInstallSealCheck> {
        Some(Rc::new(move |command, signal| {
            let found = check(command, signal);
            Box::pin(async move { Ok(found) })
        }))
    }

    /// The install is sealed, and its lookup reaches this inode.
    fn sealed(ino: u64) -> SealedInstall {
        sealed_at(&command(), &ImageIdentity { ino, ..pinned_image() })
    }

    #[test]
    fn with_require_refuses_an_unprotected_install_before_any_digest_is_read_or_anything_starts() {
        local(async {
            let t = scripted(base());
            let (seals, files, packages) = (Seen::new(), Seen::new(), Seen::new());
            let asked = seals.clone();
            let refused = open(&t, |o| {
                o.launch_seal = CodexLaunchSeal::Require;
                o.overrides.install_seal_check = seal(move |command, _| {
                    asked.push(command);
                    Err(UNSEALED.to_owned())
                });
                o.overrides.image_file = image_check(&files, Ok(pinned_image()));
                o.overrides.package_check = package_check(&packages, None);
            });
            let error = failure(refused.await);
            assert_eq!(seals.all(), [command()]);
            assert_contains(error.message(), &format!("the start would not be sealed: {UNSEALED}"));
            assert_contains(error.message(), "Install Codex where only root can change it");
            assert_has(
                &error_json(&error),
                json!({
                    "code": "NOT_SUPPORTED",
                    "details": { "reason": "codex-install-not-sealed", "check": "codex-install-seal" },
                }),
            );
            // Refused before the digests: no evidence was read from an unprotected lookup.
            assert!(files.is_empty());
            assert!(packages.is_empty());
            assert!(t.spawns().is_empty());
        });
    }

    #[test]
    fn checks_protection_first_then_the_digests_then_protection_again_all_before_the_start() {
        local(async {
            let t = scripted(base());
            let order = Seen::new();
            let session = open(&t, |o| {
                o.launch_seal = CodexLaunchSeal::Require;
                let seen = order.clone();
                o.overrides.install_seal_check = seal(move |_, _| {
                    seen.push("seal");
                    Ok(sealed(pinned_image().ino))
                });
                let seen = order.clone();
                o.overrides.image_file = Some(Rc::new(move |_| {
                    seen.push("digest");
                    Box::pin(async { Ok(pinned_image()) })
                }));
                let seen = order.clone();
                o.overrides.package_check = Some(Rc::new(move |_| {
                    seen.push("package");
                    Box::pin(async { Ok(None) })
                }));
            })
            .await
            .unwrap();
            assert_eq!(order.all(), ["seal", "digest", "package", "seal"]);
            assert_eq!(t.spawns().len(), 1);
            session.close().await.unwrap();
        });
    }

    #[test]
    fn with_require_refuses_when_the_protected_install_changed_while_the_digests_were_read() {
        local(async {
            let t = scripted(base());
            let calls = Cell::new(0);
            let refused = open(&t, |o| {
                o.launch_seal = CodexLaunchSeal::Require;
                o.overrides.install_seal_check = seal(move |_, _| {
                    calls.set(calls.get() + 1);
                    Ok(sealed(if calls.get() == 1 { pinned_image().ino } else { 4242 }))
                });
            });
            let error = failure(refused.await);
            assert_contains(error.message(), "the protected install changed while Orrery checked it");
            assert!(t.spawns().is_empty());
        });
    }

    #[test]
    fn with_require_refuses_a_digest_read_from_another_inode_than_the_protected_lookup_reaches() {
        local(async {
            let t = scripted(base());
            let refused = open(&t, |o| {
                o.launch_seal = CodexLaunchSeal::Require;
                o.overrides.install_seal_check = seal(|_, _| Ok(sealed(4242)));
            });
            let error = failure(refused.await);
            assert_contains(error.message(), "is not the file its protected lookup reaches");
            assert!(t.spawns().is_empty());
        });
    }

    #[test]
    fn with_require_refuses_a_seal_check_that_does_not_finish_in_time_starting_nothing() {
        local(async {
            let t = scripted(base());
            let refused = open(&t, |o| {
                o.launch_seal = CodexLaunchSeal::Require;
                o.overrides.package_check_timeout_ms = Some(20);
                o.overrides.install_seal_check = Some(Rc::new(|_, _| Box::pin(std::future::pending())));
            });
            let error = failure(refused.await);
            assert_has(
                &error_json(&error),
                json!({ "details": { "reason": "codex-install-not-sealed" } }),
            );
            assert_contains(error.message(), "did not finish within 20 ms");
            assert!(t.spawns().is_empty());
        });
    }

    #[test]
    fn by_default_starts_an_unsealed_install_and_says_the_start_holds_only_on_a_trusted_install() {
        local(async {
            let t = scripted(base());
            let lines = Lines::new();
            let session = open(&t, |o| {
                o.logger = Some(lines.clone());
                o.overrides.install_seal_check = seal(|_, _| Err(UNSEALED.to_owned()));
            })
            .await
            .unwrap();
            assert_eq!(t.spawns().len(), 1);
            let mut warned = lines.all();
            warned.retain(|line| line.message.starts_with("Codex start is not sealed"));
            assert_eq!(warned.len(), 1);
            assert_eq!(warned[0].level, LogLevel::Warn);
            assert_eq!(json!(warned[0].fields)["reason"], UNSEALED);
            session.close().await.unwrap();
        });
    }

    #[test]
    fn starts_a_protected_bound_install_under_require_and_says_the_start_is_sealed() {
        local(async {
            let t = scripted(base());
            let lines = Lines::new();
            let session = open(&t, |o| {
                o.logger = Some(lines.clone());
                o.launch_seal = CodexLaunchSeal::Require;
                o.overrides.install_seal_check = seal(|_, _| Ok(sealed(pinned_image().ino)));
            })
            .await
            .unwrap();
            assert_eq!(t.spawns().len(), 1);
            let mut said = lines.all();
            said.retain(|line| line.message == "Codex start is sealed: its install is root's alone");
            assert_eq!(said.len(), 1);
            assert_eq!(said[0].level, LogLevel::Info);
            assert_eq!(json!(said[0].fields)["command"], command());
            assert!(!lines.all().iter().any(|line| line.message.contains("not sealed")));
            session.close().await.unwrap();
        });
    }
}

/// The PATH Codex is started with (#1286).
mod path {
    use orrery_contracts::agents::AgentSpec;
    use orrery_model::generated::model_secrets::SecretsConfig;
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn refuses_a_path_from_a_secret_before_any_value_is_read_or_anything_starts() {
        local(async {
            let t = scripted(base());
            let (packages, authorized) = (Seen::new(), Seen::new());
            let uses = authorized.clone();
            let refused = open(&t, |o| {
                o.agent = agent(json!({ "env": { "PATH": { "secret": "path" } } }));
                // A file that does not exist: a read would fail with another error.
                let secrets = json!({
                    "path": { "host": "local", "provider": "file", "path": "/nonexistent/orrery-1286/path" },
                });
                o.secrets = Some(serde_json::from_value::<SecretsConfig>(secrets).unwrap());
                o.authorize_secret_use = Some(Rc::new(move |asked| {
                    uses.push(asked.len());
                    Box::pin(async { Ok(()) })
                }));
                o.overrides.package_check = package_check(&packages, None);
            });
            let error = failure(refused.await);
            assert_has(
                &error_json(&error),
                json!({ "code": "NOT_SUPPORTED", "details": { "reason": "codex-path-secret" } }),
            );
            assert_contains(error.message(), "PATH cannot come from a secret");
            assert!(authorized.is_empty());
            assert!(packages.is_empty());
            assert!(t.spawns().is_empty());
        });
    }

    /// Opens with this session env and agent, and checks that the package check saw the PATH Codex
    /// was started with, which it returns.
    async fn path_of(env: Option<&str>, agent: AgentSpec) -> (Option<String>, Option<Vec<String>>) {
        let t = scripted(base());
        let packages = Seen::new();
        let session = open(&t, |o| {
            o.agent = agent;
            o.env = env.map(|path| [("PATH".to_owned(), path.to_owned())].into());
            o.overrides.package_check = package_check(&packages, None);
        })
        .await
        .unwrap();
        let started = t.spawns().remove(0).options;
        let path = started.env.unwrap_or_default().get("PATH").cloned();
        assert_eq!(packages.at(0).path, path);
        session.close().await.unwrap();
        (path, started.withheld_env)
    }

    #[test]
    fn checks_then_starts_codex_with_the_path_it_was_given() {
        local(async {
            let from_agent = || agent(json!({ "env": { "PATH": "/from-agent" } }));
            let (session, _) = path_of(Some("/from-session"), from_agent()).await;
            assert_eq!(session.as_deref(), Some("/from-session"));
            let (literal, _) = path_of(None, from_agent()).await;
            assert_eq!(literal.as_deref(), Some("/from-agent"));
            let (own, _) = path_of(None, agent(json!({}))).await;
            assert_eq!(own, std::env::var("PATH").ok());
        });
    }

    /// In a process of its own, for a test cannot take PATH from the others.
    #[test]
    fn withholds_path_at_the_start_when_the_check_saw_none() {
        let name = std::thread::current().name().expect("the test's name").to_owned();
        if std::env::var_os("PATH").is_some() {
            let mut own = std::process::Command::new(std::env::current_exe().unwrap());
            let ran = own.args([&name, "--exact"]).env_remove("PATH").output().unwrap();
            let said = String::from_utf8_lossy(&ran.stdout);
            assert!(ran.status.success() && said.contains("1 passed"), "{said}");
            return;
        }
        local(async {
            let (path, withheld) = path_of(None, agent(json!({}))).await;
            assert_eq!(path, None);
            assert!(withheld.unwrap().contains(&"PATH".to_owned()));
        });
    }

    #[test]
    fn refuses_without_starting_anything_a_check_that_does_not_finish_in_time_whatever_it_says_later() {
        local(async {
            let t = scripted(base());
            let seen: Seen<AbortSignal> = Seen::new();
            let (said, finish) = Promise::with_resolver();
            let asked = seen.clone();
            let refused = open(&t, |o| {
                o.overrides.package_check_timeout_ms = Some(20);
                o.overrides.package_check = Some(Rc::new(move |about: CodexPackageCheckAsk| {
                    asked.push(about.signal);
                    Box::pin(said.clone()) as LocalBoxFuture<'static, _>
                }));
            });
            let error = failure(refused.await);
            assert_has(
                &error_json(&error),
                json!({ "details": { "reason": "codex-image-unverified", "check": "codex-package" } }),
            );
            assert_contains(
                error.message(),
                "Orrery's check of the Codex package did not finish within 20 ms",
            );
            assert!(seen.at(0).aborted());
            finish.resolve(Ok(None));
            settle().await;
            assert!(t.spawns().is_empty());
        });
    }
}

#[test]
fn stops_a_launched_process_whose_image_is_not_the_checked_file_before_saying_anything_to_it() {
    local(async {
        let another_inode = ImageIdentity {
            ino: pinned_image().ino + 1,
            ..pinned_image()
        };
        for seen in [another_inode, other_image()] {
            let t = scripted(base());
            let asked = Seen::new();
            let error = failure(open(&t, |o| o.overrides.image_digest = image_check(&asked, Ok(seen))).await);
            assert_eq!(t.spawns().len(), 1);
            assert_eq!(asked.all(), [Some(4242)]);
            assert_contains(
                error.message(),
                "the process Orrery started does not run the Codex file Orrery checked",
            );
            assert_has(
                &error_json(&error),
                json!({ "code": "NOT_SUPPORTED", "details": { "reason": "codex-image-unverified" } }),
            );
            // Launched, but no protocol message reached it, and it was stopped.
            assert!(t.peer().received().is_empty());
            assert!(t.peer().was_killed());
        }
    });
}

const NOT_A_CHILD: &str = "process 4242 is not running as a child Orrery started";

#[test]
fn refuses_when_the_launched_image_cannot_be_attested_with_orrerys_reason_only() {
    local(async {
        let t = scripted(base());
        let unknown = image_check(&Seen::new(), Err(NOT_A_CHILD.to_owned()));
        let error = failure(open(&t, |o| o.overrides.image_digest = unknown).await);
        assert_contains(
            error.message(),
            "Orrery could not attest the Codex it started: process 4242 is not running as a child",
        );
        assert!(t.peer().received().is_empty());
    });
}

#[test]
fn gives_a_process_that_exited_before_its_image_was_read_the_startup_diagnosis() {
    local(async {
        let t = scripted(base());
        let host = Rc::downgrade(&t);
        let refused = open(&t, |o| {
            o.overrides.image_digest = Some(Rc::new(move |_| {
                host.upgrade().expect("the host").peer().exit(ProcessExit::code(1));
                Box::pin(async { Err(NOT_A_CHILD.to_owned()) })
            }));
        });
        let error = failure(refused.await);
        assert_contains(error.message(), "exited with code 1 before Orrery's handshake finished");
        assert_has(
            &error_json(&error),
            json!({ "code": "AGENT_TRANSPORT", "details": { "exited": true, "exitCode": 1 } }),
        );
        assert!(t.peer().received().is_empty());
    });
}

#[test]
fn refuses_a_verified_image_whose_handshake_reports_another_version() {
    local(async {
        let other = merged(init(), json!({ "userAgent": "orrery/0.170.0 (test)" }));
        let t = scripted(base().with("initialize", other));
        let error = failure(open(&t, |_| {}).await);
        assert_has(&error_json(&error), json!({ "code": "NOT_SUPPORTED" }));
        assert_contains(error.message(), "Codex 0.170.0");
        assert!(!t.peer().was_sent("thread/start"));
    });
}
