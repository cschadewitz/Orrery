//! #1934: the hook trust store. No hook runs until its exact definition and program are trusted;
//! an edit to either ends trust; what runs is the pinned copy, never the original.

use orrery_base::ErrorCode;
use orrery_store::{HookTrustStore, HookTrustStoreOptions};

use crate::support::assert_code;

#[test]
fn is_refused_on_windows_without_the_boundary_that_keeps_it_private() {
    let options = HookTrustStoreOptions {
        platform: Some("win32"),
        ..Default::default()
    };
    let refused = HookTrustStore::new("/tmp/store", options).map(|_| ());
    assert_code(refused, ErrorCode::NotSupported);
}

#[cfg(unix)]
mod posix {
    use std::cell::RefCell;
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    use std::process::Command;
    use std::rc::Rc;

    use orrery_base::{ErrorCode, Json, json};
    use orrery_core::hooks::{DeclaredHook, HookRefusedRoot, hook_digest};
    use orrery_model::hooks::{
        HookCommandVariables, HookDefinition, HookOrigin, PathFlavour, hook_command_variables, hook_ref, hook_source_id,
    };
    use orrery_store::{
        HOOK_PINNED_DIR, HOOK_TRUST_DIR, HOOK_TRUST_FILE, HOOK_TRUST_JOURNAL, HookTrustCheck, HookTrustInput,
        HookTrustRecord, HookTrustReview, HookTrustStore, HookTrustStoreOptions, HookTrustSubjectInput,
        HookUntrustedReason, TrustedHook, open_hook_trust_store,
    };
    use orrery_testkit::local;
    use pretty_assertions::assert_eq;

    use crate::support::{TempDir, assert_code, chmod, executable, names_in, read, typed, write};

    struct Host {
        _dir: TempDir,
        base: String,
        variables: HookCommandVariables,
        roots: Vec<HookRefusedRoot>,
    }

    impl Host {
        fn new() -> Self {
            let dir = TempDir::new();
            let base = orrery_testkit::real_path(dir.path()).to_str().unwrap().to_owned();
            std::fs::create_dir_all(format!("{base}/config/hooks")).unwrap();
            std::fs::create_dir(format!("{base}/workspace")).unwrap();
            Host {
                _dir: dir,
                variables: hook_command_variables(&format!("{base}/config"), PathFlavour::Posix),
                roots: vec![HookRefusedRoot {
                    source: "workspace.root".to_owned(),
                    path: format!("{base}/workspace"),
                }],
                base,
            }
        }

        fn at(&self, name: &str) -> String {
            format!("{}/{name}", self.base)
        }

        fn store(&self) -> HookTrustStore {
            open_hook_trust_store(&self.at("store"), HookTrustStoreOptions::default()).unwrap()
        }

        /// A path under `<store>/hooks`.
        fn in_hooks(&self, name: &str) -> String {
            self.at(&format!("store/{HOOK_TRUST_DIR}/{name}"))
        }

        fn pinned(&self, digest: &str) -> String {
            let hex = digest.strip_prefix("sha256:").unwrap();
            self.in_hooks(&format!("{HOOK_PINNED_DIR}/{hex}"))
        }

        /// A shell script under `${ORRERY_HOOKS_DIR}` that writes `word` to the sentinel file.
        fn script(&self, name: &str, word: &str) -> String {
            let path = self.at(&format!("config/hooks/{name}"));
            executable(&path, &saying(word), 0o755);
            path
        }

        fn sentinel(&self) -> Option<String> {
            std::fs::read_to_string(self.at("sentinel")).ok()
        }

        fn run(&self, program: &str, args: &[&str]) -> String {
            let start = || {
                let mut command = Command::new(program);
                command.args(args).env("SENTINEL", self.at("sentinel")).output()
            };
            let mut output = start();
            // This process wrote the pinned copy, and a child that another test starts meanwhile holds it open for
            // writing until its own program runs.
            for _ in 0..100 {
                if !matches!(&output, Err(error) if error.kind() == std::io::ErrorKind::ExecutableFileBusy) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
                output = start();
            }
            let output = output.unwrap();
            assert!(output.status.success());
            String::from_utf8(output.stdout).unwrap()
        }

        /// What a runner does with a check: start a process only for a trusted hook, and only the
        /// pinned copy (#1935 runs hooks; this is the gate it must pass).
        fn run_if_trusted(&self, check: &HookTrustCheck) -> Option<String> {
            let hook = check.trusted()?;
            let program = hook.program.as_deref().unwrap();
            Some(match &hook.interpreter {
                Some(interpreter) => self.run(interpreter, &[program]),
                None => self.run(program, &[]),
            })
        }

        async fn check(&self, store: &HookTrustStore, hook: &DeclaredHook) -> HookTrustCheck {
            store.check(hook, &self.variables).await.unwrap()
        }

        fn subject<'a>(&'a self, hook: &'a DeclaredHook) -> HookTrustSubjectInput<'a> {
            HookTrustSubjectInput {
                hook,
                variables: &self.variables,
                roots: &self.roots,
            }
        }

        async fn trust(
            &self,
            store: &HookTrustStore,
            hook: &DeclaredHook,
            reviewed: &HookTrustReview,
        ) -> orrery_base::Result<HookTrustRecord> {
            let input = HookTrustInput {
                subject: self.subject(hook),
                reviewed,
                by: "owner",
            };
            store.trust(input).await
        }

        /// The owner's two steps: review `hook`, then trust exactly what the review showed.
        async fn trust_reviewed(
            &self,
            store: &HookTrustStore,
            hook: &DeclaredHook,
        ) -> orrery_base::Result<HookTrustRecord> {
            let reviewed = store.inspect(self.subject(hook)).await?;
            self.trust(store, hook, &reviewed).await
        }
    }

    fn saying(word: &str) -> String {
        format!("#!/bin/sh\nprintf '%s' {word} > \"$SENTINEL\"\nprintf '%s' {word}\n")
    }

    fn declared(definition: Json, origin: HookOrigin) -> DeclaredHook {
        let definition: HookDefinition = typed(definition);
        DeclaredHook {
            source_id: hook_source_id(&origin),
            r#ref: hook_ref(&origin, &definition.id),
            definition,
            origin,
        }
    }

    fn command_hook(program: &str, extra: Json) -> DeclaredHook {
        let mut command = json!({ "program": program, "interpreter": "/bin/sh" });
        command
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let definition = json!({ "id": "notify", "event": "run.finished", "command": command });
        declared(definition, HookOrigin::Daemon)
    }

    fn notify() -> DeclaredHook {
        command_hook("${ORRERY_HOOKS_DIR}/notify.sh", json!({}))
    }

    fn http_hook(id: &str) -> DeclaredHook {
        let http = json!({ "url": "https://hooks.example.com/x" });
        let definition = json!({ "id": id, "event": "run.finished", "http": http });
        declared(definition, HookOrigin::Daemon)
    }

    #[track_caller]
    fn assert_untrusted(check: HookTrustCheck, reason: HookUntrustedReason) {
        let expected = HookTrustCheck::Untrusted {
            r#ref: "daemon/notify".to_owned(),
            reason,
        };
        assert_eq!(check, expected);
    }

    fn mode(path: &str) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    fn exists(path: &str) -> bool {
        std::fs::exists(path).unwrap()
    }

    #[test]
    fn an_untrusted_hook_never_starts_a_process_and_a_trusted_one_runs_its_pinned_copy() {
        local(async {
            let host = Host::new();
            let (original, store) = (host.script("notify.sh", "original"), host.store());
            let before = host.check(&store, &notify()).await;
            assert_eq!(host.run_if_trusted(&before), None);
            assert_untrusted(before, HookUntrustedReason::Untrusted);
            assert_eq!(host.sentinel(), None);

            let record = host.trust_reviewed(&store, &notify()).await.unwrap();
            let digest = hook_digest(read(&original));
            assert_eq!(record.program_digest, Some(digest.clone()));
            let shell = std::fs::canonicalize("/bin/sh").unwrap().to_str().unwrap().to_owned();
            assert_eq!(record.interpreter_path, Some(shell));
            let after = host.check(&store, &notify()).await;
            assert_eq!(after.trusted().unwrap().program.as_ref(), Some(&host.pinned(&digest)));
            assert_eq!(host.run_if_trusted(&after).unwrap(), "original");
            assert_eq!(host.sentinel().unwrap(), "original");
            // What an `http` send compares at its boundary.
            assert_eq!(store.current_sync("daemon/notify").unwrap(), Some(record));
            assert_eq!(store.current_sync("daemon/other").unwrap(), None);
        });
    }

    #[test]
    fn keeps_the_store_and_its_pinned_copies_private() {
        local(async {
            let host = Host::new();
            host.script("notify.sh", "original");
            let record = host.trust_reviewed(&host.store(), &notify()).await.unwrap();
            let pinned = host.pinned(record.program_digest.as_ref().unwrap());
            let dir = host.at("store/hooks");
            for private in [&dir, &host.in_hooks(HOOK_PINNED_DIR), &pinned] {
                assert_eq!(mode(private), 0o700);
            }
            for file in [HOOK_TRUST_FILE, HOOK_TRUST_JOURNAL] {
                assert_eq!(mode(&host.in_hooks(file)), 0o600);
            }
            // Committed and checkpointed: the journal is empty, the checkpoint holds the record.
            assert_eq!(read(&host.in_hooks(HOOK_TRUST_JOURNAL)), "");
            // As the TypeScript store writes it.
            let expected = json!({ "version": 1, "seq": 1, "records": [record] });
            let mut expected = orrery_js::json::stringify_indent(&expected, 2);
            expected.push('\n');
            assert_eq!(read(&host.in_hooks(HOOK_TRUST_FILE)), expected);
            assert!(!names_in(&dir).iter().any(|name| name.ends_with(".tmp")));
        });
    }

    #[test]
    fn editing_the_original_after_trust_makes_the_hook_untrusted() {
        local(async {
            let host = Host::new();
            let (original, store) = (host.script("notify.sh", "original"), host.store());
            let record = host.trust_reviewed(&store, &notify()).await.unwrap();
            write(&original, "#!/bin/sh\nprintf '%s' edited > \"$SENTINEL\"\n");
            let check = host.check(&store, &notify()).await;
            assert_eq!(host.run_if_trusted(&check), None);
            assert_untrusted(check, HookUntrustedReason::ProgramChanged);
            assert_eq!(host.sentinel(), None);
            let pinned = host.pinned(record.program_digest.as_ref().unwrap());
            assert_eq!(host.run("/bin/sh", &[&pinned]), "original");
            // Trusting again pins the new bytes; the old copy stays for whoever trusted it.
            let again = host.trust_reviewed(&store, &notify()).await.unwrap();
            assert_ne!(again.program_digest, record.program_digest);
            let check = host.check(&store, &notify()).await;
            assert_eq!(host.run_if_trusted(&check).unwrap(), "");
            assert_eq!(host.sentinel().unwrap(), "edited");
            assert!(exists(&pinned));
        });
    }

    #[test]
    fn trusts_only_what_was_reviewed() {
        local(async {
            let host = Host::new();
            let (original, store, hook) = (host.script("notify.sh", "original"), host.store(), notify());
            let reviewed = store.inspect(host.subject(&hook)).await.unwrap();
            assert_eq!(reviewed.r#ref, "daemon/notify");
            assert!(orrery_core::hooks::is_hook_digest(&reviewed.definition_digest));
            assert_eq!(reviewed.program_path.as_ref(), Some(&original));
            assert_eq!(reviewed.program_digest, Some(hook_digest(read(&original))));
            // Reviewing writes nothing.
            assert!(!exists(&host.at("store")));
            // The program changes after the review: the bytes that would be pinned are not the ones reviewed.
            write(&original, "#!/bin/sh\nprintf '%s' changed > \"$SENTINEL\"\n");
            let longer = command_hook("${ORRERY_HOOKS_DIR}/notify.sh", json!({ "args": ["--more"] }));
            let other_files = HookTrustReview {
                program_digest: Some(hook_digest("#!/bin/sh\n")),
                interpreter_path: Some("/bin/bash".to_owned()),
                ..reviewed.clone()
            };
            let other_ref = HookTrustReview {
                r#ref: "daemon/other".to_owned(),
                ..reviewed.clone()
            };
            let stale = [
                (&hook, &reviewed, json!(["programDigest"])),
                (&longer, &reviewed, json!(["definitionDigest", "programDigest"])),
                (&hook, &other_files, json!(["programDigest", "interpreterPath"])),
                (&hook, &other_ref, json!(["ref", "programDigest"])),
            ];
            for (hook, reviewed, keys) in stale {
                let refusal = host.trust(&store, hook, reviewed).await;
                let refusal = assert_code(refusal, ErrorCode::RevisionStale);
                assert_eq!(refusal.detail("stale"), Some(&keys));
            }
            assert!(store.records().await.unwrap().is_empty());
            assert!(!exists(&host.in_hooks(HOOK_PINNED_DIR)));
            let check = host.check(&store, &hook).await;
            assert_eq!(host.run_if_trusted(&check), None);
            assert_eq!(host.sentinel(), None);
            // Reviewing again and naming what is there now trusts exactly that.
            let record = host.trust_reviewed(&store, &hook).await.unwrap();
            assert_eq!(record.program_digest, Some(hook_digest(read(&original))));
            assert!(host.check(&store, &hook).await.trusted().is_some());
        });
    }

    #[test]
    fn swapping_the_original_between_check_and_execution_cannot_change_what_runs() {
        local(async {
            let host = Host::new();
            let (original, store) = (host.script("notify.sh", "original"), host.store());
            host.trust_reviewed(&store, &notify()).await.unwrap();
            let check = host.check(&store, &notify()).await;
            assert!(check.trusted().is_some());
            // Between the check and the start: the original is replaced, by rename and by link.
            let evil = host.at("evil.sh");
            executable(&evil, &saying("swapped"), 0o755);
            std::fs::rename(&original, format!("{original}.old")).unwrap();
            symlink(&evil, &original).unwrap();
            assert_eq!(host.run_if_trusted(&check).unwrap(), "original");
            assert_eq!(host.sentinel().unwrap(), "original");
            // The next check sees the swap: the program now resolves elsewhere.
            assert_untrusted(host.check(&store, &notify()).await, HookUntrustedReason::ProgramMoved);
        });
    }

    #[test]
    fn key_order_keeps_trust_and_any_change_to_the_definition_ends_it() {
        local(async {
            let host = Host::new();
            host.script("notify.sh", "original");
            let store = host.store();
            host.trust_reviewed(&store, &notify()).await.unwrap();
            let program = "${ORRERY_HOOKS_DIR}/notify.sh";
            let reordered = json!({
                "command": { "interpreter": "/bin/sh", "program": program },
                "event": "run.finished",
                "id": "notify",
            });
            let reordered = declared(reordered, HookOrigin::Daemon);
            assert!(host.check(&store, &reordered).await.trusted().is_some());
            let slower = json!({
                "id": "notify",
                "event": "run.finished",
                "timeout": 5,
                "command": { "program": program, "interpreter": "/bin/sh" },
            });
            for changed in [
                command_hook(program, json!({ "args": ["--loud"] })),
                declared(slower, HookOrigin::Daemon),
                http_hook("notify"),
            ] {
                assert_untrusted(
                    host.check(&store, &changed).await,
                    HookUntrustedReason::DefinitionChanged,
                );
            }
            // The same definition declared in another scope is another hook.
            let elsewhere = DeclaredHook {
                r#ref: "workflow/deploy/notify".to_owned(),
                origin: HookOrigin::Workflow {
                    workflow_id: "deploy".to_owned(),
                },
                ..notify()
            };
            assert_eq!(host.check(&store, &elsewhere).await.trusted(), None);
        });
    }

    #[test]
    fn revocation_reaches_every_holder_at_its_next_check() {
        local(async {
            let host = Host::new();
            host.script("notify.sh", "original");
            let daemon = host.store();
            host.trust_reviewed(&daemon, &notify()).await.unwrap();
            // Two runs, each with its own view of the store, and a CLI revoking through a third.
            let views = [host.store(), host.store(), daemon];
            for view in &views {
                assert!(host.check(view, &notify()).await.trusted().is_some());
            }
            assert!(host.store().revoke("daemon/notify", "owner").await.unwrap());
            for view in &views {
                assert_untrusted(host.check(view, &notify()).await, HookUntrustedReason::Untrusted);
                assert_eq!(view.current_sync("daemon/notify").unwrap(), None);
            }
            assert!(!views[2].revoke("daemon/notify", "owner").await.unwrap());
        });
    }

    #[test]
    fn refuses_a_program_or_interpreter_inside_a_root_agents_can_write() {
        local(async {
            let host = Host::new();
            let inside = host.at("workspace/hook.sh");
            write(&inside, "#!/bin/sh\n");
            symlink(&inside, host.at("config/hooks/linked.sh")).unwrap();
            for program in [&inside, "${ORRERY_HOOKS_DIR}/linked.sh"] {
                let hook = command_hook(program, json!({}));
                let refusal = host.trust_reviewed(&host.store(), &hook).await;
                let refusal = assert_code(refusal, ErrorCode::ConfigInvalid);
                assert!(refusal.message().contains("program is inside workspace.root"));
            }
            // A bare interpreter name is resolved on PATH when trusted, and checked like a program.
            host.script("notify.sh", "original");
            executable(&host.at("workspace/bin/node"), "#!/bin/sh\n", 0o755);
            let program = "${ORRERY_HOOKS_DIR}/notify.sh";
            let interpreted = command_hook(program, json!({ "interpreter": "node" }));
            let path = format!("relative/bin::{}", host.at("workspace/bin"));
            let options = HookTrustStoreOptions {
                env: Some(vec![("PATH".to_owned(), path)]),
                ..Default::default()
            };
            let store = HookTrustStore::new(&host.at("store"), options).unwrap();
            let refusal = host.trust_reviewed(&store, &interpreted).await;
            let refusal = assert_code(refusal, ErrorCode::ConfigInvalid);
            assert!(refusal.message().contains("interpreter is inside workspace.root"));
            assert!(host.store().records().await.unwrap().is_empty());
        });
    }

    #[test]
    fn a_damaged_or_loosened_pinned_copy_is_not_run() {
        local(async {
            let host = Host::new();
            host.script("notify.sh", "original");
            let store = host.store();
            let record = host.trust_reviewed(&store, &notify()).await.unwrap();
            let pinned = host.pinned(record.program_digest.as_ref().unwrap());
            let damaged = HookUntrustedReason::PinnedCopyDamaged;
            chmod(&pinned, 0o755);
            assert_untrusted(host.check(&store, &notify()).await, damaged);
            chmod(&pinned, 0o700);
            write(&pinned, "#!/bin/sh\necho tampered\n");
            assert_untrusted(host.check(&store, &notify()).await, damaged);
            std::fs::remove_file(&pinned).unwrap();
            assert_untrusted(host.check(&store, &notify()).await, damaged);
        });
    }

    #[test]
    fn trusts_an_http_hook_by_its_definition_alone() {
        local(async {
            let host = Host::new();
            let (store, hook) = (host.store(), http_hook("post"));
            let record = host.trust_reviewed(&store, &hook).await.unwrap();
            assert_eq!((&record.program_digest, &record.program_path), (&None, &None));
            let trusted = TrustedHook {
                r#ref: "daemon/post".to_owned(),
                trust_hash: record.trust_hash,
                program: None,
                program_digest: None,
                interpreter: None,
                server_definition: None,
            };
            assert_eq!(host.check(&store, &hook).await, HookTrustCheck::Trusted(trusted));
        });
    }

    // ------------------------------------- an mcp hook's trust covers its server's definition (#1943)

    fn page() -> DeclaredHook {
        let page = json!({ "id": "page", "event": "run.finished", "mcp": { "server": "pager", "tool": "page" } });
        declared(page, HookOrigin::Daemon)
    }

    fn covered(check: &HookTrustCheck) -> Option<&str> {
        check.trusted()?.server_definition.as_deref()
    }

    #[test]
    fn a_server_defined_otherwise_ends_trust_until_it_is_reviewed_again_and_the_old_review_trusts_nothing() {
        local(async {
            let host = Host::new();
            let defined = Rc::new(RefCell::new(Some("m1:a")));
            let now = defined.clone();
            let server_definition = move |server: &str| match server {
                "pager" => now.borrow().map(str::to_owned),
                _ => None,
            };
            let options = HookTrustStoreOptions {
                server_definition: Some(Rc::new(server_definition)),
                ..Default::default()
            };
            let store = open_hook_trust_store(&host.at("store"), options).unwrap();
            let hook = page();
            let reviewed = store.inspect(host.subject(&hook)).await.unwrap();
            host.trust(&store, &hook, &reviewed).await.unwrap();
            assert_eq!(covered(&host.check(&store, &hook).await), Some("m1:a"));

            *defined.borrow_mut() = Some("m1:b");
            let changed = HookTrustCheck::Untrusted {
                r#ref: hook.r#ref.clone(),
                reason: HookUntrustedReason::DefinitionChanged,
            };
            assert_eq!(host.check(&store, &hook).await, changed);
            assert_code(host.trust(&store, &hook, &reviewed).await, ErrorCode::RevisionStale);
            host.trust_reviewed(&store, &hook).await.unwrap();
            assert_eq!(covered(&host.check(&store, &hook).await), Some("m1:b"));

            *defined.borrow_mut() = None;
            assert_eq!(host.check(&store, &hook).await, changed);
            let refusal = assert_code(store.inspect(host.subject(&hook)).await, ErrorCode::ConfigInvalid);
            assert_eq!(
                refusal.message(),
                "the hook's MCP server 'pager' is not in the capability catalog"
            );
        });
    }

    #[test]
    fn a_store_that_is_not_told_how_servers_are_defined_trusts_no_mcp_hook() {
        local(async {
            let host = Host::new();
            let refusal = host.trust_reviewed(&host.store(), &page()).await;
            assert_code(refusal, ErrorCode::ConfigInvalid);
        });
    }

    #[test]
    fn checking_an_empty_store_creates_nothing() {
        local(async {
            let host = Host::new();
            let store = host.store();
            assert_untrusted(host.check(&store, &notify()).await, HookUntrustedReason::Untrusted);
            assert!(store.records().await.unwrap().is_empty());
            assert!(!exists(&host.at("store")));
        });
    }

    fn revoke_line(seq: i64, reference: &str) -> String {
        let at = "2026-01-01T00:00:00.000Z";
        let entry = json!({ "seq": seq, "op": "revoke", "ref": reference, "at": at, "by": "owner" });
        orrery_js::json::stringify(&entry) + "\n"
    }

    #[test]
    fn a_committed_journal_line_is_seen_before_its_checkpoint_and_a_torn_one_never_is() {
        local(async {
            let host = Host::new();
            host.script("notify.sh", "original");
            let store = host.store();
            let record = host.trust_reviewed(&store, &notify()).await.unwrap();
            let journal = host.in_hooks(HOOK_TRUST_JOURNAL);
            // A crash after the journal line for a revoke was flushed, before the checkpoint.
            write(&journal, revoke_line(2, "daemon/notify"));
            assert!(store.records().await.unwrap().is_empty());
            // A crash in the middle of writing a line: not committed, so not seen.
            write(&journal, r#"{"seq":2,"op":"revoke","ref":"daemon/no"#);
            assert_eq!(store.records().await.unwrap(), [record]);
            // The next writer folds the committed state and drops the torn tail before appending.
            assert!(store.revoke("daemon/notify", "owner").await.unwrap());
            let checkpoint: Json = orrery_js::json::parse(&read(&host.in_hooks(HOOK_TRUST_FILE))).unwrap();
            assert_eq!(checkpoint, json!({ "version": 1, "seq": 2, "records": [] }));
            assert_eq!(read(&journal), "");
        });
    }

    #[test]
    fn a_gap_or_a_malformed_line_is_a_damaged_store_and_nothing_in_it_is_trusted() {
        local(async {
            let host = Host::new();
            host.script("notify.sh", "original");
            let store = host.store();
            host.trust_reviewed(&store, &notify()).await.unwrap();
            let journal = host.in_hooks(HOOK_TRUST_JOURNAL);
            write(&journal, revoke_line(3, "daemon/x"));
            let check = store.check(&notify(), &host.variables).await;
            assert_code(check, ErrorCode::StoreFormat);
            assert_code(store.current_sync("daemon/notify"), ErrorCode::StoreFormat);
            write(&journal, "{\"seq\":2,\"op\":\"trust\"}\n");
            assert_code(store.records().await, ErrorCode::StoreFormat);
        });
    }
}
