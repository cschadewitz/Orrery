//! From `packages/protocol/test/first-run-fence-volume.test.ts`, `first-run-fence-device.test.ts` and
//! `first-run-fence-windows-boot.test.ts`, and what the app's first-run tests ask of the fence itself.

use super::*;

const MACHINE: &str = "3f2504e0-4f89-11d3-9a0c-0305e82c3301";
/// The boot environment GUID, unchanged across the restart as #947 saw it. Never the identity.
const GUID: &str = "a7f989ea-f2e8-11f1-a4dc-9dcaad084c3b";

fn windows_boot(machine: &str, boot_count: u64) -> FenceBoot {
    windows_fence_boot(&WindowsStart {
        boot_count,
        machine: machine.to_owned(),
    })
    .unwrap()
}

#[test]
fn a_local_persistent_volume_is_accepted_and_no_other() {
    // Linux's numbers (linux/magic.h).
    for (name, kind) in [
        ("ext2/3/4", 0xef53),
        ("XFS", 0x5846_5342),
        ("Btrfs", 0x9123_683e),
        ("local overlay (reference-container upper storage)", 0x794c_7630),
    ] {
        assert!(is_local(kind), "{name}");
    }
    for (name, kind) in [
        ("tmpfs", 0x0102_1994),
        ("ramfs", 0x8584_58f6),
        ("NFS", 0x6969),
        ("FUSE", 0x6573_5546),
        ("an unknown type", 0),
    ] {
        assert!(!is_local(kind), "{name}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_volume_that_is_not_local_is_refused() {
    let error = assert_fence_volume("/proc").unwrap_err();
    assert_eq!(error.message(), "First-run fence volume unavailable");
}

/// diskutil is asked about the device, for it refuses a plain folder (#2516).
#[test]
fn the_device_of_a_folder_is_read_from_what_df_answers() {
    const HEADER: &str = "Filesystem   512-blocks      Used Available Capacity  Mounted on\n";
    for (line, device) in [
        (
            "/dev/disk3s5   965595304 512000000 400000000    57%    /System/Volumes/Data\n",
            "/dev/disk3s5",
        ),
        (
            "/dev/disk3s1s1 965595304  20000000 400000000     5%    /\n",
            "/dev/disk3s1s1",
        ),
        (
            "/dev/disk5     965595304  20000000 400000000     5%    /Volumes/A disk\n",
            "/dev/disk5",
        ),
    ] {
        assert_eq!(fence_device(&format!("{HEADER}{line}")).unwrap(), device);
    }
    for line in [
        "//person@server/share 965595304 1 2 1% /Volumes/share\n",
        "map auto_home 0 0 0 100% /System/Volumes/Data/home\n",
        "server:/dev/disk3s5 965595304 1 2 1% /Volumes/share\n",
        "",
    ] {
        let error = fence_device(&format!("{HEADER}{line}")).unwrap_err();
        assert_eq!(error.message(), "First-run fence volume unavailable", "{line}");
    }
}

#[test]
fn apple_volumes_are_internal_and_apfs() {
    let plist = |internal: &str, kind: &str| {
        format!(
            "<dict>\n\t<key>FilesystemType</key>\n\t<string>{kind}</string>\n\t<key>Internal</key>\n\t{internal}\n</dict>"
        )
    };
    assert!(is_internal_apfs(&plist("<true/>", "apfs")));
    assert!(is_internal_apfs(&plist("<true />", "apfs")));
    assert!(!is_internal_apfs(&plist("<false/>", "apfs")));
    assert!(!is_internal_apfs(&plist("<true/>", "hfs")));
    assert!(!is_internal_apfs(""));
}

#[test]
fn apple_machines_are_named_by_the_registry() {
    let registry = |name: &str| format!("  \"IOPolledInterface\" = \"x\"\n  \"IOPlatformUUID\" = \"{name}\"\n");
    let name = "3F2504E0-4F89-11D3-9A0C-0305E82C3301";
    assert_eq!(macos_machine(&registry(name)), Some(name));
    assert_eq!(macos_machine(&registry("3F2504E0")), None);
    assert_eq!(macos_machine(&registry(&format!("{name}0"))), None);
    assert_eq!(macos_machine("\"IOPlatformUUID\""), None);
}

#[test]
fn a_windows_boot_changes_on_every_start_of_the_same_installation_and_only_then() {
    let before = windows_boot(MACHINE, 4);
    assert_eq!(windows_boot(MACHINE, 4), before);
    let after = windows_boot(MACHINE, 5);
    assert_ne!(after.boot_id, before.boot_id);
    assert_eq!(after.host_hash, before.host_hash);
    assert_eq!(after.kernel_domain, "win32:host");
    assert_ne!(after.boot_id, GUID);
}

#[test]
fn a_windows_boot_is_a_version_8_uuid_and_never_the_boot_environment_guid() {
    // What TypeScript answers for the same start, also where the fence records it.
    let id = "341f305c-610d-8cd4-8dbc-3cb4a07c86d2";
    assert_eq!(windows_fence_boot_id(MACHINE, 4), id);
    assert_eq!(windows_boot(MACHINE, 4).boot_id, id);
    for count in 0..64 {
        let id = windows_fence_boot_id(MACHINE, count);
        assert!(is_uuid(&id) && id.as_bytes()[14] == b'8', "{id}");
        assert_eq!(id, id.to_lowercase());
    }
    assert_eq!(&GUID[14..15], "1");
}

#[test]
fn installations_with_the_same_boot_count_differ() {
    let one = windows_boot(MACHINE, 4);
    let other = windows_boot("00000000-0000-4000-8000-000000001768", 4);
    assert_ne!(other.boot_id, one.boot_id);
    assert_ne!(other.host_hash, one.host_hash);
}

#[test]
fn an_older_windows_boot_record_is_told_by_its_format_only() {
    let now = windows_boot(MACHINE, 4);
    assert!(!legacy_windows_fence_boot(&now));
    let old = FenceBoot {
        boot_id: GUID.to_owned(),
        ..now
    };
    assert!(legacy_windows_fence_boot(&old));
    // Linux and macOS boot ids are never Windows records, whatever their version.
    assert!(!legacy_windows_fence_boot(&FenceBoot {
        kernel_domain: "4:4026531840".to_owned(),
        ..old
    }));
}

#[test]
fn a_port_comes_from_the_workspaces_identity() {
    let directory = FenceDirectory {
        path: "/a/é\u{2028}\"".to_owned(),
        dev: "1".to_owned(),
        ino: "2".to_owned(),
        uid: "0".to_owned(),
    };
    // What TypeScript answers.
    assert_eq!(fence_port(&directory), 56145);
}

#[test]
fn a_journal_holds_attempts_and_what_compaction_leaves() {
    let base = tempfile::tempdir().unwrap();
    let journal = base.path().to_str().unwrap();
    let attempts = |names: &[&str]| {
        for name in fs::readdir(journal).unwrap() {
            fs::rmdir(join(&[journal, &name])).unwrap();
        }
        for name in names {
            fs::mkdir(join(&[journal, name])).unwrap();
        }
        first_run_attempts(journal).unwrap()
    };
    let named = |names: &[&str]| Some(names.iter().map(ToString::to_string).collect::<Vec<_>>());
    assert_eq!(attempts(&[]), None);
    assert_eq!(attempts(&["000001"]), named(&["000001"]));
    assert_eq!(attempts(&["000002", "000001"]), named(&["000001", "000002"]));
    assert_eq!(attempts(&["000001", "000003"]), None);
    assert_eq!(attempts(&["000004"]), None);
    let folded = [
        "000004",
        "000005",
        "checkpoint-000003.json",
        "checkpoint-000004.pending",
        "discarded-000002",
    ];
    assert_eq!(attempts(&folded), named(&["000004", "000005"]));
    assert_eq!(attempts(&["000004", "checkpoint-000004.pending"]), None);
    assert_eq!(attempts(&["checkpoint-000004.json"]), None);
    assert_eq!(attempts(&["000001", "note"]), None);
    assert_eq!(attempts(&["000001", "0000002"]), None);
}

/// The fence around a whole workspace. Only on Linux, whose container has a volume and a machine it accepts.
#[cfg(target_os = "linux")]
mod workspace {
    use serde_json::json;

    use super::*;

    /// A first-run workspace the way the app sets it up, with one claim that no process has taken yet.
    struct Workspace {
        _base: tempfile::TempDir,
        root: String,
        names: FirstRunLayout,
    }

    const TOKEN: &str = "launch-token";

    /// `directory`, unless its port could be one that the kernel gives to any outgoing connection: then another
    /// test could have it (`fence-ports.ts`).
    fn has_quiet_port(directory: &FenceDirectory) -> bool {
        let port = fence_port(directory);
        let range = fs::read_text("/proc/sys/net/ipv4/ip_local_port_range").unwrap();
        let mut ends = range.split_whitespace().map(|end| end.parse::<u16>().unwrap());
        let (low, high) = (ends.next().unwrap(), ends.next().unwrap());
        !(low..=high).contains(&port) && TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
    }

    fn remove(path: &str) {
        let options = orrery_sys::fs::RmOptions {
            recursive: true,
            ..Default::default()
        };
        fs::rm(path, options).unwrap();
    }

    impl Workspace {
        /// `legacy` is the set of names from before the rename.
        fn new(legacy: bool) -> Self {
            // Beside the test program: the temporary directory can be in memory, which the fence refuses.
            let program = std::env::current_exe().unwrap();
            let base = tempfile::tempdir_in(program.parent().unwrap()).unwrap();
            let top = fs::realpath(base.path()).unwrap();
            let root = (0..500)
                .map(|index| {
                    let root = join(&[&top, &index.to_string()]);
                    fs::mkdir_mode(&root, 0o700).unwrap();
                    root
                })
                .find(|root| has_quiet_port(&fence_directory(root).unwrap()))
                .unwrap();
            fs::write_file(
                join(&[
                    &root,
                    if legacy {
                        LEGACY_FIRST_RUN_CONFIG
                    } else {
                        FIRST_RUN_CONFIG
                    },
                ]),
                "version: 1\n",
            )
            .unwrap();
            let names = first_run_layout(&root).unwrap();
            let workspace = Self {
                _base: base,
                root,
                names,
            };
            fs::mkdir_mode(&workspace.names.journal, 0o700).unwrap();
            let anchor = FirstRunAnchor {
                version: 1,
                workspace: fence_directory(&workspace.root).unwrap(),
                journal: fence_directory(&workspace.names.journal).unwrap(),
            };
            fence_write(&workspace.names.anchor, &anchor).unwrap();
            workspace.reserve(1, None);
            workspace
        }

        fn reserve(&self, number: usize, change: Option<(&str, Value)>) -> String {
            let attempt = join(&[&self.names.journal, &format!("{number:06}")]);
            fs::mkdir_mode(&attempt, 0o700).unwrap();
            let store = exists(&self.names.store).unwrap();
            let mut claim = json!({
                "version": 2,
                "reservationId": crypto::random_uuid(),
                "workspace": fence_directory(&self.root).unwrap(),
                "configHash": fence_hash("version: 1\n"),
                "previous": null,
                "launchHash": fence_hash(TOKEN),
                "fence": "kernel-lifetime-v1",
                "boot": fence_boot().unwrap(),
                "store": store.then(|| fence_directory(&self.names.store).unwrap()),
            });
            if let Some((name, value)) = change {
                claim[name] = value;
            }
            fence_write(&join(&[&attempt, "claim.json"]), &claim).unwrap();
            attempt
        }

        async fn enter(&self, token: Option<&str>) -> Result<Option<FirstRunWriterHold>> {
            enter_first_run_writer(&self.root, &self.names.store, token).await
        }

        async fn refusal(&self, token: Option<&str>) -> String {
            self.enter(token).await.err().unwrap().message().to_string()
        }
    }

    #[tokio::test]
    async fn a_writer_is_admitted_once_and_holds_the_fence_to_the_end() {
        for legacy in [false, true] {
            let workspace = Workspace::new(legacy);
            let names = ["claim.json", "writer.json"];
            assert_eq!(workspace.names.store.ends_with(".orca"), legacy);
            let hold = workspace.enter(Some(TOKEN)).await.unwrap().unwrap();
            assert!(hold.check());
            assert_eq!(hold.store, fence_directory(&workspace.names.store).unwrap());
            assert_eq!(hold.previous, None);
            let attempt = join(&[&workspace.names.journal, "000001"]);
            assert_eq!(fs::readdir(&attempt).unwrap().len(), names.len());
            let text = fence_read(&join(&[&attempt, names[1]]), FENCE_READ_LIMIT).unwrap();
            let writer = FirstRunWriter::parse(&text).unwrap();
            assert_eq!(js_json::stringify(&writer) + "\n", text);
            assert_eq!(writer.process_id, i64::from(process::pid()));
            assert_eq!(writer.claim_hash, hold.claim_hash);
            // What it tells others, and that they cannot come in.
            let said = observe_first_run_fence(&hold.workspace).await;
            assert_eq!(said, Some(Value::String(fence_hash(text.trim_end()))));
            let port = fence_port(&hold.workspace);
            assert_eq!(
                workspace.refusal(Some(TOKEN)).await,
                format!("listen EADDRINUSE: address already in use 127.0.0.1:{port}")
            );
            // A later attempt retires this one, and so does a store that is another directory.
            workspace.reserve(2, None);
            assert!(!hold.check());
            remove(&join(&[&workspace.names.journal, "000002"]));
            assert!(hold.check());
            fs::rename(&workspace.names.store, format!("{}-moved", workspace.names.store)).unwrap();
            assert!(!hold.check());
            // Without the hold the fence still stands.
            drop(hold);
            assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_err());
        }
    }

    #[tokio::test]
    async fn a_writer_without_the_launch_is_refused() {
        const CAPABILITY: &str = "First-run writer requires an owned launch capability";
        const UNAUTHORIZED: &str = "First-run launch no longer authorized";
        let workspace = Workspace::new(false);
        assert_eq!(workspace.refusal(None).await, CAPABILITY);
        assert_eq!(workspace.refusal(Some("")).await, CAPABILITY);
        assert_eq!(workspace.refusal(Some("other")).await, UNAUTHORIZED);
        let store = &workspace.names.store;
        let other = join(&[&workspace.root, "other"]);
        let refused = enter_first_run_writer(&workspace.root, &other, Some(TOKEN)).await;
        assert_eq!(refused.err().unwrap().message(), CAPABILITY);
        // From elsewhere, into the workspace's store or anything in it.
        let outside = fs::realpath(std::env::temp_dir()).unwrap();
        let inside = join(&[store, "deep", "down"]);
        for path in [store, &inside] {
            let refused = enter_first_run_writer(&outside, path, Some(TOKEN)).await;
            assert_eq!(
                refused.err().unwrap().message(),
                "First-run writer requires the selected configuration"
            );
            assert_eq!(
                assert_no_unowned_first_run_mutation(path).unwrap_err().message(),
                "First-run mutation requires owned daemon admission"
            );
        }
        assert_no_unowned_first_run_mutation(&outside).unwrap();
        assert!(
            enter_first_run_writer(&outside, &outside, None)
                .await
                .unwrap()
                .is_none()
        );
        // Each refusal gave the fence back, so that the right one still comes in.
        fs::write_file(&workspace.names.config, "version: 2\n").unwrap();
        assert_eq!(workspace.refusal(Some(TOKEN)).await, UNAUTHORIZED);
        fs::write_file(&workspace.names.config, "version: 1\n").unwrap();
        fs::mkdir_mode(store, 0o700).unwrap();
        assert_eq!(
            workspace.refusal(Some(TOKEN)).await,
            "First-run store changed before launch"
        );
        fs::rmdir(store).unwrap();
        assert!(workspace.enter(Some(TOKEN)).await.unwrap().unwrap().check());
    }

    #[tokio::test]
    async fn a_claim_for_something_else_is_refused() {
        // Another directory of this user's.
        let elsewhere = Workspace::new(false);
        let directory = || serde_json::to_value(fence_directory(&elsewhere.root).unwrap()).unwrap();
        let mut boot = serde_json::to_value(fence_boot().unwrap()).unwrap();
        boot["bootId"] = json!(MACHINE);
        for (name, value, message) in [
            ("boot", boot, "First-run launch no longer authorized"),
            ("workspace", directory(), "First-run launch no longer authorized"),
            (
                "configHash",
                json!(fence_hash("")),
                "First-run launch no longer authorized",
            ),
            ("store", directory(), "First-run store changed before launch"),
            ("version", json!(1), "First-run claim is not valid"),
            ("previous", json!("none"), "First-run claim is not valid"),
            ("fence", json!("lease"), "First-run claim is not valid"),
            ("extra", json!(1), "First-run claim is not valid"),
        ] {
            let workspace = Workspace::new(false);
            remove(&join(&[&workspace.names.journal, "000001"]));
            workspace.reserve(1, Some((name, value)));
            assert_eq!(workspace.refusal(Some(TOKEN)).await, message, "{name}");
        }
        // The anchor names the directories it was written for.
        let workspace = Workspace::new(false);
        let moved = format!("{}-moved", workspace.names.journal);
        fs::rename(&workspace.names.journal, &moved).unwrap();
        fs::mkdir_mode(&workspace.names.journal, 0o700).unwrap();
        assert_eq!(workspace.refusal(Some(TOKEN)).await, "First-run anchor changed");
    }

    #[tokio::test]
    async fn a_closed_fence_gives_its_port_back() {
        let workspace = Workspace::new(false);
        let directory = fence_directory(&workspace.root).unwrap();
        assert_eq!(observe_first_run_fence(&directory).await, None);
        for _ in 0..20 {
            let fence = acquire_first_run_fence(&directory, Box::new(|| None)).await.unwrap();
            assert!(fence.listening());
            // It has nothing to say, which is not JSON.
            assert_eq!(observe_first_run_fence(&directory).await, None);
            fence.close().await.unwrap();
        }
    }

    #[test]
    fn a_directory_is_the_users_own_and_named_without_links() {
        let workspace = Workspace::new(false);
        let link = format!("{}-link", workspace.root);
        fs::symlink(&workspace.root, &link, orrery_sys::fs::LinkKind::File).unwrap();
        for path in [link, join(&[&workspace.root, FIRST_RUN_CONFIG])] {
            let error = fence_directory(&path).unwrap_err();
            assert_eq!(error.message(), "First-run fence directory unavailable");
        }
        let gone = fence_directory(&join(&[&workspace.root, "gone"])).unwrap_err();
        assert!(gone.is_errno("ENOENT"));
    }

    #[test]
    fn evidence_is_a_small_file_with_one_name() {
        let workspace = Workspace::new(false);
        let path = join(&[&workspace.root, "evidence"]);
        fence_write(&path, &json!({ "a": 1 })).unwrap();
        assert_eq!(fence_read(&path, 8).unwrap(), "{\"a\":1}\n");
        assert_eq!(fs::stat(&path).unwrap().mode & 0o777, 0o600);
        assert!(fence_write(&path, &json!({})).unwrap_err().is_errno("EEXIST"));
        let unavailable = |path: &str, limit| fence_read(path, limit).unwrap_err().message().to_string();
        assert_eq!(unavailable(&path, 7), "First-run fence evidence unavailable");
        assert_eq!(
            unavailable(&workspace.root, 4096),
            "First-run fence evidence unavailable"
        );
        let second = join(&[&workspace.root, "second"]);
        fs::link(&path, &second).unwrap();
        assert_eq!(unavailable(&path, 8), "First-run fence evidence unavailable");
        fs::unlink(&second).unwrap();
        fs::symlink(&path, &second, orrery_sys::fs::LinkKind::File).unwrap();
        assert!(fence_read(&second, 8).unwrap_err().is_errno("ELOOP"));
    }
}
