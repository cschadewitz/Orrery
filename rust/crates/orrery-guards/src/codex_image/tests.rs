//! From packages/agents/test/codex-image-1162.test.ts and codex-package-1286.test.ts.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::process::{Command, Stdio};
use std::rc::Rc;

use super::*;

fn sha(bytes: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn is_digest(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A directory of the test's own, with no link in its path.
struct Root {
    _dir: tempfile::TempDir,
    path: String,
}

impl Root {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = fs::canonicalize(dir.path()).unwrap().to_str().unwrap().to_owned();
        Root { _dir: dir, path }
    }

    fn at(&self, file: &str) -> String {
        format!("{}/{file}", self.path)
    }

    fn write(&self, file: &str, text: &str) {
        let at = self.at(file);
        fs::create_dir_all(Path::new(&at).parent().unwrap()).unwrap();
        fs::write(&at, text).unwrap();
        fs::set_permissions(&at, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn mkdir(&self, dir: &str) {
        fs::create_dir_all(self.at(dir)).unwrap();
    }
}

/// A program that stays until it is stopped, and is a copy of its own so its image is known.
struct Child(std::process::Child);

impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

mod verified_images {
    use super::*;

    #[test]
    fn keeps_one_digest_per_version_and_platform() {
        let pinned = pin(pin(CODEX_VERIFIED_IMAGES, "0.171.0").unwrap(), "linux-x64").unwrap();
        assert!(is_digest(pinned));
        assert_eq!(codex_version_for_image(pinned, "linux-x64"), Some("0.171.0"));
        assert_eq!(codex_version_for_image(pinned, "darwin-arm64"), None);
        assert_eq!(codex_version_for_image(&"0".repeat(64), "linux-x64"), None);
        assert_eq!(codex_image_target_for("linux", "x64"), "linux-x64");
        assert!(codex_image_target().starts_with("linux-"));
    }

    #[test]
    fn package_files_are_pinned_for_every_entrypoint_and_never_name_it() {
        for (version, images) in CODEX_VERIFIED_IMAGES {
            for (target, _) in *images {
                let files = pin(pin(CODEX_VERIFIED_PACKAGE_FILES, version).unwrap(), target).unwrap();
                for file in [
                    "codex-package.json",
                    "codex-resources/bwrap",
                    "bin/codex-code-mode-host",
                    "codex-path/rg",
                ] {
                    assert!(pin(files, file).is_some(), "{version} {target} {file}");
                }
                assert_eq!(pin(files, "bin/codex"), None);
                assert!(files.iter().all(|(_, digest)| is_digest(digest)));
            }
        }
    }
}

mod own_child {
    use super::*;

    #[tokio::test]
    async fn hashes_the_image_the_kernel_runs_for_a_child_with_that_files_inode() {
        let sleep = fs::canonicalize("/bin/sleep").unwrap();
        let child = Child(Command::new(&sleep).arg("10").stdin(Stdio::null()).spawn().unwrap());
        let meta = fs::metadata(&sleep).unwrap();
        let expected = ImageIdentity {
            sha256: sha(fs::read(&sleep).unwrap()),
            dev: meta.dev(),
            ino: meta.ino(),
        };
        let own = own_child_image_digest(Some(child.0.id()), CODEX_IMAGE_CHECK_TIMEOUT_MS).await;
        assert_eq!(own.as_ref(), Ok(&expected));
        // The same identity the check before a start reads from the file.
        let file = file_image_identity(sleep.to_str().unwrap(), CODEX_IMAGE_CHECK_TIMEOUT_MS, None).await;
        assert_eq!(file.as_ref(), Ok(&expected));
        assert_eq!(proc_image_sha256(child.0.id()).await, Ok(expected.sha256));
    }

    #[tokio::test]
    async fn gives_up_on_a_check_that_does_not_finish_in_time() {
        // A pipe nobody writes to: its open never returns, so nothing can finish in time.
        let root = Root::new();
        assert!(Command::new("mkfifo").arg(root.at("pipe")).status().unwrap().success());
        let late = file_image_identity(&root.at("pipe"), 20, None).await;
        assert_eq!(late, Err("Orrery's check did not finish within 20 ms".to_owned()));
        // Let the blocked thread end, or the runtime waits for it.
        drop(fs::OpenOptions::new().write(true).open(root.at("pipe")).unwrap());
    }

    #[tokio::test]
    async fn refuses_a_process_that_is_not_its_own_child_and_an_unknown_pid() {
        let me = std::process::id();
        assert_eq!(
            own_child_image_digest(Some(me), 1_000).await,
            Err(format!("process {me} is not running as a child Orrery started"))
        );
        for pid in [Some(1), None] {
            assert_eq!(
                own_child_image_digest(pid, 1_000).await,
                Err("its process id is unknown".to_owned())
            );
        }
    }

    #[tokio::test]
    async fn refuses_a_child_that_is_gone() {
        let mut child = Command::new("/bin/true").spawn().unwrap();
        child.wait().unwrap();
        let gone = own_child_image_digest(Some(child.id()), 1_000).await.unwrap_err();
        assert!(gone.contains("not running"), "{gone}");
    }

    #[tokio::test]
    async fn reads_a_files_identity_and_refuses_what_is_not_a_readable_regular_file() {
        let root = Root::new();
        root.write("codex", "not codex");
        let meta = fs::metadata(root.at("codex")).unwrap();
        assert_eq!(
            file_image_identity(&root.at("codex"), 1_000, None).await,
            Ok(ImageIdentity {
                sha256: sha("not codex"),
                dev: meta.dev(),
                ino: meta.ino()
            })
        );
        assert_eq!(
            file_image_identity(&root.path, 1_000, None).await,
            Err("it is not a regular file".to_owned())
        );
        let missing = file_image_identity(&root.at("missing"), 1_000, None).await.unwrap_err();
        assert!(missing.starts_with("it cannot be read (ENOENT"), "{missing}");
        // Any other code is told in Node's words too.
        let out_of_files = std::io::Error::from_raw_os_error(24);
        assert_eq!(
            super::super::reason(&out_of_files, "open", Some("/x")),
            "EMFILE: too many open files, open '/x'"
        );
    }
}

mod package {
    use super::*;

    const FILES: &[(&str, &str)] = &[
        ("codex-package.json", "{}"),
        ("codex-resources/bwrap", "bwrap"),
        ("codex-path/rg", "rg"),
    ];

    fn build(root: &Root, files: &[(&str, &str)]) {
        root.write("bin/codex", "codex");
        for (file, text) in files {
            root.write(file, text);
        }
    }

    fn without(file: &str) -> Vec<(&'static str, &'static str)> {
        FILES.iter().copied().filter(|(name, _)| *name != file).collect()
    }

    /// Run `check` with the pins of `FILES`.
    async fn with_pins<T>(check: impl AsyncFnOnce(PackagePins<'_>) -> T) -> T {
        let digests: Vec<_> = FILES.iter().map(|(file, text)| (*file, sha(text))).collect();
        let files: Vec<_> = digests.iter().map(|(file, digest)| (*file, digest.as_str())).collect();
        check(&[("1.0.0", &[("linux-x64", &files)])]).await
    }

    async fn check(root: &Root, entrypoint: &str, target: &str) -> Option<String> {
        with_pins(async |pins| check_codex_package(&root.at(entrypoint), "1.0.0", target, None, pins).await)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn accepts_a_package_whose_files_all_have_their_pinned_digests() {
        let root = Root::new();
        build(&root, FILES);
        assert_eq!(check(&root, "bin/codex", "linux-x64").await, None);
    }

    #[tokio::test]
    async fn refuses_a_file_that_differs_from_its_pin() {
        let root = Root::new();
        build(&root, FILES);
        root.write("codex-resources/bwrap", "another bwrap");
        assert_eq!(
            check(&root, "bin/codex", "linux-x64").await.unwrap(),
            "the package's codex-resources/bwrap is not the file Orrery verified for Codex 1.0.0"
        );
    }

    #[tokio::test]
    async fn refuses_a_missing_file() {
        let root = Root::new();
        build(&root, &without("codex-path/rg"));
        let why = check(&root, "bin/codex", "linux-x64").await.unwrap();
        assert!(why.starts_with("the package's codex-path/rg cannot be read"), "{why}");
    }

    #[tokio::test]
    async fn refuses_a_pinned_file_reached_through_a_link_even_to_identical_bytes() {
        let root = Root::new();
        build(&root, &without("codex-resources/bwrap"));
        root.write("elsewhere", "bwrap");
        root.mkdir("codex-resources");
        symlink(root.at("elsewhere"), root.at("codex-resources/bwrap")).unwrap();
        assert_eq!(
            check(&root, "bin/codex", "linux-x64").await.unwrap(),
            "the package's codex-resources/bwrap is not a plain file"
        );
    }

    #[tokio::test]
    async fn refuses_a_pinned_file_under_a_linked_directory() {
        let root = Root::new();
        build(&root, &without("codex-path/rg"));
        root.write("other/rg", "rg");
        symlink(root.at("other"), root.at("codex-path")).unwrap();
        assert_eq!(
            check(&root, "bin/codex", "linux-x64").await.unwrap(),
            "the package's codex-path is not a plain directory"
        );
    }

    #[tokio::test]
    async fn refuses_an_entrypoint_that_is_not_a_packages_bin_codex() {
        let root = Root::new();
        assert_eq!(
            check(&root, "codex", "linux-x64").await.unwrap(),
            "its command is not the bin/codex of a Codex package"
        );
    }

    #[tokio::test]
    async fn refuses_a_version_or_target_with_no_pinned_files() {
        let root = Root::new();
        build(&root, FILES);
        assert_eq!(
            check(&root, "bin/codex", "linux-arm64").await.unwrap(),
            "Orrery has no pinned package files for Codex 1.0.0 on linux-arm64"
        );
    }

    #[tokio::test]
    async fn runs_under_one_deadline_with_the_path_check() {
        let root = Root::new();
        build(&root, FILES);
        let entrypoint = root.at("bin/codex");
        let preflight = async |timeout_ms| {
            with_pins(async |pins| {
                check_codex_preflight(&entrypoint, "1.0.0", "linux-x64", None, timeout_ms, pins).await
            })
            .await
        };
        assert_eq!(preflight(30_000).await, None);
        assert_eq!(
            preflight(0).await.unwrap(),
            "Orrery's check of the Codex package did not finish within 0 ms"
        );
    }
}

mod bounded {
    use super::*;

    const LATE: &str = "Orrery's check of the Codex package did not finish within 20 ms";

    #[tokio::test(start_paused = true)]
    async fn refuses_once_the_deadline_passes_and_tells_the_work() {
        let seen = Rc::new(Cell::new(None));
        let result = bounded_check(20, async |stop: CancellationToken| {
            seen.set(Some(stop));
            std::future::pending::<Result<Option<String>, CheckStopped>>().await
        })
        .await;
        assert_eq!(result.unwrap(), LATE);
        assert!(seen.take().unwrap().is_cancelled());
    }

    #[tokio::test(start_paused = true)]
    async fn a_result_that_arrives_as_the_deadline_passes_does_not_count() {
        let result = bounded_check(20, async |_| {
            // Time runs out while the work runs, without a wait in it.
            tokio::time::advance(Duration::from_millis(20)).await;
            Ok::<_, CheckStopped>(None)
        })
        .await;
        assert_eq!(result.unwrap(), LATE);
    }

    #[tokio::test]
    async fn does_not_start_the_check_when_the_deadline_has_already_passed() {
        let started = Cell::new(false);
        let result = bounded_check(0, async |_| {
            started.set(true);
            Ok::<_, CheckStopped>(None)
        })
        .await;
        assert_eq!(
            result.unwrap(),
            "Orrery's check of the Codex package did not finish within 0 ms"
        );
        assert!(!started.get());
    }

    #[tokio::test]
    async fn refuses_with_the_reason_when_the_work_fails() {
        assert_eq!(bounded_check(1_000, async |_| Err("broke")).await.unwrap(), "broke");
    }

    #[tokio::test]
    async fn stops_the_package_and_path_checks_at_their_next_step_once_the_signal_fires() {
        let root = Root::new();
        root.write("bin/codex", "");
        let stopped = CancellationToken::new();
        stopped.cancel();
        let package = check_codex_package(
            &root.at("bin/codex"),
            "0.171.0",
            "linux-x64",
            Some(&stopped),
            CODEX_VERIFIED_PACKAGE_FILES,
        )
        .await;
        assert_eq!(package.unwrap_err().to_string(), "Orrery's check was stopped");
        root.write("bin/bwrap", "");
        let path = check_system_bwrap(Some(&root.at("bin")), Some(&stopped), &RealFs).await;
        assert_eq!(path, Err(CheckStopped));
    }
}

#[derive(Clone, Default)]
struct Node {
    uid: u32,
    mode: Option<u32>,
    link: Option<String>,
    ino: u64,
}

fn owned_by(uid: u32) -> Node {
    Node { uid, ..Node::default() }
}

fn link(uid: u32, to: &str) -> Node {
    Node {
        uid,
        link: Some(to.to_owned()),
        ..Node::default()
    }
}

/// A filesystem of `path -> node`; directories and files are mode 0o755 unless given.
#[derive(Clone, Default)]
struct Fixture(BTreeMap<String, Node>);

impl Fixture {
    fn roots(paths: &[&str]) -> Self {
        Fixture(paths.iter().map(|path| ((*path).to_owned(), owned_by(0))).collect())
    }

    fn with(mut self, path: &str, node: Node) -> Self {
        self.0.insert(path.to_owned(), node);
        self
    }

    fn without(mut self, path: &str) -> Self {
        self.0.remove(path);
        self
    }

    fn node(&self, path: &str) -> io::Result<&Node> {
        self.0.get(path).ok_or_else(|| io::ErrorKind::NotFound.into())
    }
}

#[async_trait(?Send)]
impl LookupFs for Fixture {
    async fn lstat(&self, path: &str) -> io::Result<LookupEntry> {
        let node = self.node(path)?;
        Ok(LookupEntry {
            uid: node.uid,
            mode: node.mode.unwrap_or(0o755),
            is_symlink: node.link.is_some(),
        })
    }

    async fn readlink(&self, path: &str) -> io::Result<String> {
        Ok(self.node(path)?.link.clone().unwrap())
    }

    async fn stat(&self, path: &str) -> io::Result<(u64, u64)> {
        let mut path = path.to_owned();
        loop {
            let node = self.node(&path)?;
            match &node.link {
                None => return Ok((7, node.ino.max(1))),
                Some(to) => path = to.clone(),
            }
        }
    }
}

mod system_bwrap {
    use super::*;

    async fn check(path: Option<&str>) -> Option<String> {
        check_system_bwrap(path, None, &RealFs).await.unwrap()
    }

    #[tokio::test]
    async fn accepts_a_path_with_no_bubblewrap_and_skips_entries_that_are_not_directories() {
        let root = Root::new();
        root.write("file", "");
        assert_eq!(
            check(Some(&format!("{}:{}", root.at("none"), root.at("file")))).await,
            None
        );
        assert_eq!(check(None).await, None);
    }

    #[tokio::test]
    async fn refuses_a_bubblewrap_the_users_own_processes_could_replace() {
        let root = Root::new();
        root.write("bin/bwrap", "");
        let why = check(Some(&format!("/nowhere:{}", root.at("bin")))).await.unwrap();
        let expected = format!(
            "Codex would run the bubblewrap at {} on its PATH instead of its own",
            root.at("bin/bwrap")
        );
        assert!(why.starts_with(&expected), "{why}");
    }

    #[tokio::test]
    async fn refuses_a_link_to_a_root_owned_file_from_a_directory_that_is_not_roots_alone() {
        let root = Root::new();
        root.mkdir("bin");
        symlink("/bin/sh", root.at("bin/bwrap")).unwrap();
        let why = check(Some(&root.at("bin"))).await.unwrap();
        assert!(why.contains("is not root's alone"), "{why}");
    }

    #[tokio::test]
    async fn checks_the_path_the_child_looks_up_a_dotdot_after_a_link_is_refused() {
        // root/link -> root/real/sub, so the kernel reads root/link/../bin as root/real/bin, where a
        // replaceable bwrap is, while the string collapses to root/bin, where there is none.
        let root = Root::new();
        root.mkdir("real/sub");
        root.write("real/bin/bwrap", "");
        symlink(root.at("real/sub"), root.at("link")).unwrap();
        let entry = format!("{}/../bin", root.at("link"));
        assert!(Path::new(&format!("{entry}/bwrap")).exists());
        assert!(!Path::new(&root.at("bin/bwrap")).exists());
        assert_eq!(
            check(Some(&format!("/usr/bin:{entry}"))).await.unwrap(),
            format!(
                "Codex's PATH has the entry \"{entry}\", which Orrery cannot check as Codex would look it up (an empty, relative, \".\" or \"..\" entry). Give Codex a PATH of absolute directories"
            )
        );
    }

    #[tokio::test]
    async fn refuses_an_entry_whose_meaning_depends_on_how_it_resolves() {
        for (path, entry) in [
            ("/usr/bin::/bin", ""),
            ("/usr/bin:bin", "bin"),
            ("/usr/./bin", "/usr/./bin"),
            ("", ""),
        ] {
            let fs = Fixture::roots(&["/"]);
            let why = check_system_bwrap(Some(path), None, &fs).await.unwrap().unwrap();
            let expected = format!("Codex's PATH has the entry \"{entry}\", which Orrery cannot check");
            assert!(why.starts_with(&expected), "{path}: {why}");
        }
    }

    #[tokio::test]
    async fn checks_a_link_in_the_looked_up_path_itself() {
        let root = Root::new();
        root.mkdir("sys");
        symlink("/usr/bin", root.at("sys/bin")).unwrap();
        // A link the user owns, or in a directory that is not root's alone, can be repointed.
        let found = check(Some(&root.at("sys/bin"))).await;
        if Path::new("/usr/bin/bwrap").exists() {
            assert!(found.unwrap().contains("is not root's alone"));
        } else {
            assert_eq!(found, None);
        }
    }

    #[tokio::test]
    async fn refuses_a_bubblewrap_it_cannot_check() {
        let root = Root::new();
        root.write("locked/bwrap", "");
        fs::set_permissions(root.at("locked"), fs::Permissions::from_mode(0o000)).unwrap();
        let why = check(Some(&root.at("locked"))).await.unwrap();
        fs::set_permissions(root.at("locked"), fs::Permissions::from_mode(0o755)).unwrap();
        // Root reads through a mode-0 directory: then the file is found, and refused as the user's.
        if fs::metadata("/proc/self").unwrap().uid() == 0 {
            assert!(why.contains("is not root's alone"), "{why}");
        } else {
            assert!(why.starts_with("Orrery could not check the bubblewrap at"), "{why}");
        }
    }

    fn root_tree() -> Fixture {
        Fixture::roots(&[
            "/",
            "/opt",
            "/usr",
            "/usr/lib",
            "/usr/lib/bin",
            "/usr/lib/bin/bwrap",
            "/home",
        ])
        .with("/home/you", owned_by(1000))
    }

    async fn on(fs: Fixture, path: &str) -> Option<String> {
        check_system_bwrap(Some(path), None, &fs).await.unwrap()
    }

    #[tokio::test]
    async fn refuses_a_root_owned_path_that_reaches_the_file_through_a_link_of_the_users() {
        // /opt/sys (root's link) -> /home/you/hop (the user's link) -> /usr/lib/bin. The path
        // looked up and the file reached are both root's alone; the hop between them is not.
        let fs = root_tree()
            .with("/opt/sys", link(0, "/home/you/hop"))
            .with("/home/you/hop", link(1000, "/usr/lib/bin"));
        assert_eq!(
            on(fs, "/opt/sys").await.unwrap(),
            "Codex would run the bubblewrap at /opt/sys/bwrap on its PATH instead of its own, and /home/you is not root's alone (owned by root and writable by no one else)"
        );
    }

    #[tokio::test]
    async fn refuses_a_link_the_user_owns_even_in_a_root_only_directory() {
        let fs = root_tree()
            .with("/opt/sys", link(0, "hop"))
            .with("/opt/hop", link(1000, "../usr/lib/bin"));
        let why = on(fs, "/opt/sys").await.unwrap();
        assert!(why.contains("and /opt/hop is not root's alone"), "{why}");
    }

    #[tokio::test]
    async fn refuses_a_writable_directory_on_the_way_and_follows_relative_links_from_where_they_are() {
        let open = Node {
            mode: Some(0o775),
            ..Node::default()
        };
        let fs = root_tree()
            .with("/usr/lib", open)
            .with("/opt/sys", link(0, "../usr/lib/bin"));
        let why = on(fs, "/opt/sys").await.unwrap();
        assert!(why.contains("and /usr/lib is not root's alone"), "{why}");
    }

    #[tokio::test]
    async fn accepts_a_chain_of_roots_own_links_to_a_root_only_file() {
        let fs = root_tree()
            .with("/opt/sys", link(0, "/opt/sys2"))
            .with("/opt/sys2", link(0, "../usr/lib/bin"));
        assert_eq!(on(fs, "/opt/sys").await, None);
    }

    #[tokio::test]
    async fn skips_an_entry_where_nothing_is_found_even_under_a_directory_of_the_users() {
        assert_eq!(on(root_tree(), "/home/you/bin:/nowhere").await, None);
    }

    #[tokio::test]
    async fn refuses_a_lookup_that_follows_more_links_than_linux_would() {
        let fs = root_tree().with("/opt/loop", link(0, "/opt/loop"));
        assert_eq!(
            on(fs, "/opt/loop").await.unwrap(),
            "Orrery could not check the bubblewrap at /opt/loop/bwrap on Codex's PATH (more than 40 links on the way)"
        );
    }

    #[tokio::test]
    async fn accepts_an_installed_system_bubblewrap() {
        let root_only = |path: &Path| {
            path.ancestors().all(|at| {
                let m = fs::symlink_metadata(at).unwrap();
                m.uid() == 0 && m.mode() & 0o022 == 0
            })
        };
        // Only where the machine has one, as in the TypeScript test.
        for dir in ["/usr/bin", "/bin"] {
            if let Ok(real) = fs::canonicalize(format!("{dir}/bwrap"))
                && root_only(&real)
            {
                assert_eq!(check(Some(dir)).await, None);
            }
        }
    }
}

mod sealed_install {
    use super::*;

    const PKG: &str = "/usr/lib/node_modules/codex/vendor";
    const PINS: PackagePins<'static> = &[
        (
            "1.0.0",
            &[("linux-x64", &[("codex-resources/bwrap", "b"), ("codex-path/rg", "r")])],
        ),
        ("1.1.0", &[("linux-x64", &[("codex-resources/bwrap", "b2")])]),
    ];

    fn file(ino: u64) -> Node {
        Node { ino, ..Node::default() }
    }

    fn root_install() -> Fixture {
        Fixture::roots(&[
            "/",
            "/usr",
            "/usr/lib",
            "/usr/lib/node_modules",
            "/usr/lib/node_modules/codex",
            PKG,
            &format!("{PKG}/bin"),
            &format!("{PKG}/codex-resources"),
            &format!("{PKG}/codex-path"),
            "/home",
        ])
        .with(&format!("{PKG}/bin/codex"), file(11))
        .with(&format!("{PKG}/codex-resources/bwrap"), file(12))
        .with(&format!("{PKG}/codex-path/rg"), file(13))
        .with("/home/you", owned_by(1000))
    }

    async fn check_at(fs: &Fixture, entrypoint: &str, target: &str) -> Result<SealedInstall, String> {
        check_codex_install_sealed(entrypoint, target, None, PINS, fs)
            .await
            .unwrap()
    }

    async fn check(fs: &Fixture) -> Result<SealedInstall, String> {
        check_at(fs, &format!("{PKG}/bin/codex"), "linux-x64").await
    }

    #[tokio::test]
    async fn accepts_an_install_that_is_roots_alone_and_gives_the_file_each_lookup_reached() {
        let files = check(&root_install()).await.unwrap().files;
        let expected = [
            (format!("{PKG}/bin/codex"), "7:11".to_owned()),
            (format!("{PKG}/codex-path/rg"), "7:13".to_owned()),
            (format!("{PKG}/codex-resources/bwrap"), "7:12".to_owned()),
        ];
        assert_eq!(files.into_iter().collect::<Vec<_>>(), expected);
    }

    #[tokio::test]
    async fn refuses_an_install_under_the_users_own_directory() {
        let mut fs = root_install();
        for (path, node) in root_install().0 {
            if let Some(rest) = path.strip_prefix(PKG) {
                fs = fs.with(&format!("/home/you/codex{rest}"), Node { uid: 1000, ..node });
            }
        }
        assert_eq!(
            check_at(&fs, "/home/you/codex/bin/codex", "linux-x64")
                .await
                .unwrap_err(),
            "/home/you, on the way to /home/you/codex/bin/codex, is not root's alone (owned by root and writable by no one else)"
        );
    }

    #[tokio::test]
    async fn refuses_a_pinned_file_the_user_owns_though_the_entrypoint_is_roots() {
        let bwrap = format!("{PKG}/codex-resources/bwrap");
        assert_eq!(
            check(&root_install().with(&bwrap, owned_by(1000))).await.unwrap_err(),
            format!("{bwrap}, on the way to {bwrap}, is not root's alone (owned by root and writable by no one else)")
        );
    }

    #[tokio::test]
    async fn refuses_a_package_directory_others_may_write() {
        let open = Node {
            mode: Some(0o777),
            ..Node::default()
        };
        let why = check(&root_install().with(&format!("{PKG}/bin"), open))
            .await
            .unwrap_err();
        let expected = format!("{PKG}/bin, on the way to {PKG}/bin/codex, is not root's alone");
        assert!(why.starts_with(&expected), "{why}");
    }

    #[tokio::test]
    async fn refuses_a_root_owned_path_that_reaches_the_package_through_a_link_of_the_users() {
        let fs = root_install()
            .with("/opt", owned_by(0))
            .with("/opt/codex", link(0, "/home/you/hop"))
            .with("/home/you/hop", link(1000, PKG));
        let why = check_at(&fs, "/opt/codex/bin/codex", "linux-x64").await.unwrap_err();
        assert!(
            why.starts_with("/home/you, on the way to /opt/codex/bin/codex"),
            "{why}"
        );
    }

    #[tokio::test]
    async fn refuses_a_missing_pinned_file_a_relative_entrypoint_and_a_target_with_no_pins() {
        let fs = root_install();
        assert_eq!(
            check(&fs.clone().without(&format!("{PKG}/codex-path/rg")))
                .await
                .unwrap_err(),
            format!("Orrery found nothing at {PKG}/codex-path/rg")
        );
        assert_eq!(
            check_at(&fs, "bin/codex", "linux-x64").await.unwrap_err(),
            "its command is not an absolute path"
        );
        assert_eq!(
            check_at(&fs, &format!("{PKG}/codex"), "linux-x64").await.unwrap_err(),
            "its command is not the bin/codex of a Codex package"
        );
        assert_eq!(
            check_at(&fs, &format!("{PKG}/bin/codex"), "darwin-arm64")
                .await
                .unwrap_err(),
            "Orrery has no pinned package files for Codex on darwin-arm64"
        );
    }

    #[tokio::test]
    async fn stops_once_the_signal_fires() {
        let stopped = CancellationToken::new();
        stopped.cancel();
        let entrypoint = format!("{PKG}/bin/codex");
        let result = check_codex_install_sealed(&entrypoint, "linux-x64", Some(&stopped), PINS, &root_install()).await;
        assert_eq!(result, Err(CheckStopped));
    }

    #[tokio::test]
    async fn on_the_real_filesystem_refuses_a_package_in_a_directory_that_is_not_roots_alone() {
        // The test's own temporary directory: the user's, or sticky and world-writable (/tmp).
        let root = Root::new();
        root.write("bin/codex", "codex");
        let why = check_codex_install_sealed(&root.at("bin/codex"), "linux-x64", None, PINS, &RealFs)
            .await
            .unwrap()
            .unwrap_err();
        assert!(
            why.contains("is not root's alone") || why.contains("Orrery found nothing at"),
            "{why}"
        );
    }
}
