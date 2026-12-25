//! packages/engine/test/feedback-verify-inputs.test.ts: materializing a snapshot tree by object id
//! and proving it, the work directory's digest, the probe's reading of a namespace, and (where the
//! host offers it) commands run in bubblewrap.
//!
//! The namespace cases need a Linux host whose system bubblewrap may make a user namespace. Where
//! it may not they do nothing, unless `ORRERY_REQUIRE_VERIFY_ISOLATION=1` (the feedback verify
//! inputs workflow sets it), where that is a failure.
#![cfg(unix)]

use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

use orrery_base::AbortController;
use tempfile::TempDir;

use super::*;

/// A directory under the temporary directory's own path, with no link on the way.
fn temp() -> TempDir {
    tempfile::Builder::new()
        .prefix("orrery-verify-inputs-test-")
        .tempdir()
        .unwrap()
}

fn chmod(path: impl AsRef<Path>, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// A repository with a file, an executable, a link, a nested file and a CRLF attribute.
struct Repository {
    dir: TempDir,
    tree: String,
}

impl Repository {
    fn new() -> Self {
        let mut repository = Repository {
            dir: temp(),
            tree: String::new(),
        };
        let root = repository.dir.path();
        repository.run(&["init", "-q"], None);
        std::fs::write(root.join("a.txt"), "x\ny\n").unwrap();
        std::fs::write(root.join(".gitattributes"), "a.txt eol=crlf\n").unwrap();
        std::fs::write(root.join("run.sh"), "#!/bin/sh\necho hi\n").unwrap();
        chmod(root.join("run.sh"), 0o755);
        std::fs::create_dir_all(root.join("src/deep")).unwrap();
        std::fs::write(root.join("src/deep/b.txt"), "b\n").unwrap();
        symlink("src/deep/b.txt", root.join("link")).unwrap();
        repository.run(&["add", "-A"], None);
        repository.run(&["commit", "-qm", "init"], None);
        repository.tree = repository.run(&["rev-parse", "HEAD^{tree}"], None);
        repository
    }

    fn run(&self, args: &[&str], index: Option<&str>) -> String {
        const IDENTITY: [&str; 6] = [
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "core.safecrlf=false",
        ];
        let mut git = Command::new("git");
        git.args(IDENTITY).args(args).current_dir(self.dir.path());
        if let Some(index) = index {
            git.env("GIT_INDEX_FILE", index);
        }
        let output = git.output().unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    /// The tree written into a fresh directory, which is given with the directory it is in.
    async fn work(&self) -> (TempDir, PathBuf) {
        let parent = temp();
        let work = parent.path().join("work");
        materialize_feedback_tree(self, &self.tree, work.to_str().unwrap())
            .await
            .unwrap();
        (parent, work)
    }

    async fn prove(&self, work: &Path, mode: TreeProof) -> Result<()> {
        prove_feedback_tree(self, &self.tree, work.to_str().unwrap(), mode).await
    }
}

#[async_trait(?Send)]
impl FeedbackTreeGit for Repository {
    async fn git(&self, args: &[&str], index: Option<&str>) -> Result<String> {
        Ok(self.run(args, index))
    }
}

fn names(dir: &Path) -> Vec<String> {
    let names = names_in(dir.to_str().unwrap()).unwrap().into_iter();
    names.map(|name| name.into_string().unwrap()).collect()
}

fn relink(target: &str, link: PathBuf) {
    std::fs::remove_file(&link).unwrap();
    symlink(target, link).unwrap();
}

type Change = fn(&Path);

mod materializing_a_snapshot_tree {
    use pretty_assertions::assert_eq;

    use super::*;

    #[tokio::test(flavor = "local")]
    async fn writes_exactly_the_tree_unconverted_with_no_git_directory_and_proves_it() {
        let repository = Repository::new();
        let (_parent, work) = repository.work().await;
        assert_eq!(names(&work), [".gitattributes", "a.txt", "link", "run.sh", "src"]);
        // The attribute would have written CRLF; the bytes are the blob's.
        assert_eq!(std::fs::read_to_string(work.join("a.txt")).unwrap(), "x\ny\n");
        repository.prove(&work, TreeProof::Exact).await.unwrap();
    }

    #[tokio::test(flavor = "local")]
    async fn refuses_a_directory_that_differs_from_the_tree_in_any_way() {
        let repository = Repository::new();
        let cases: [(Change, &str); 9] = [
            (
                |w| std::fs::write(w.join("extra.txt"), "x").unwrap(),
                "the work directory holds extra.txt, which the snapshot does not",
            ),
            (
                |w| std::fs::create_dir(w.join("empty")).unwrap(),
                "the work directory holds empty, which the snapshot does not",
            ),
            (
                |w| std::fs::write(w.join("a.txt"), "x\nz\n").unwrap(),
                "the work directory does not hold a.txt as the snapshot does",
            ),
            (
                |w| std::fs::remove_file(w.join("src/deep/b.txt")).unwrap(),
                "the work directory does not hold src/deep/b.txt as the snapshot does",
            ),
            (
                |w| chmod(w.join("run.sh"), 0o644),
                "the work directory does not hold run.sh as the snapshot does",
            ),
            (
                |w| chmod(w.join("a.txt"), 0o755),
                "the work directory does not hold a.txt as the snapshot does",
            ),
            (
                |w| relink("a.txt", w.join("link")),
                "the work directory does not hold link as the snapshot does",
            ),
            (
                |w| relink("src/deep/b.txt", w.join("a.txt")),
                "the work directory does not hold a.txt as the snapshot does",
            ),
            (
                |w| {
                    std::fs::remove_dir_all(w.join("src")).unwrap();
                    symlink("/tmp", w.join("src")).unwrap();
                },
                "the work directory does not hold src/deep/b.txt as the snapshot does",
            ),
        ];
        for (change, message) in cases {
            let (_parent, work) = repository.work().await;
            change(&work);
            let error = repository.prove(&work, TreeProof::Exact).await.unwrap_err();
            assert!(error.is(ErrorCode::RunState));
            assert_eq!(error.message(), message);
        }
    }

    #[tokio::test(flavor = "local")]
    async fn with_tracked_other_entries_may_be_there_but_every_tracked_path_must_still_be_the_trees() {
        let repository = Repository::new();
        let (_parent, work) = repository.work().await;
        std::fs::create_dir_all(work.join("node_modules/x")).unwrap();
        std::fs::write(work.join("node_modules/x/index.js"), "1").unwrap();
        repository.prove(&work, TreeProof::Tracked).await.unwrap();
        std::fs::write(work.join("src/deep/b.txt"), "changed\n").unwrap();
        let error = repository.prove(&work, TreeProof::Tracked).await.unwrap_err();
        assert!(error.is(ErrorCode::RunState));
    }

    #[tokio::test(flavor = "local")]
    async fn refuses_a_tree_that_holds_a_submodule() {
        let repository = Repository::new();
        let head = repository.run(&["rev-parse", "HEAD"], None);
        let entry = format!("160000,{head},sub");
        repository.run(&["update-index", "--add", "--cacheinfo", &entry], None);
        let tree = repository.run(&["write-tree"], None);
        assert!(!feedback_tree_bindable(&repository, &tree).await);
        assert!(feedback_tree_bindable(&repository, &repository.tree).await);
        let parent = temp();
        let work = parent.path().join("work");
        let error = materialize_feedback_tree(&repository, &tree, work.to_str().unwrap())
            .await
            .unwrap_err();
        assert!(error.is(ErrorCode::RunState));
    }

    #[tokio::test(flavor = "local")]
    async fn proves_the_tree_of_a_repository_with_sha256_object_ids() {
        let mut repository = Repository {
            dir: temp(),
            tree: String::new(),
        };
        repository.run(&["init", "-q", "--object-format=sha256"], None);
        std::fs::write(repository.dir.path().join("a.txt"), "x\n").unwrap();
        repository.run(&["add", "-A"], None);
        repository.tree = repository.run(&["write-tree"], None);
        assert_eq!(repository.tree.len(), 64);
        let (_parent, work) = repository.work().await;
        std::fs::write(work.join("a.txt"), "y\n").unwrap();
        assert!(
            repository
                .prove(&work, TreeProof::Exact)
                .await
                .unwrap_err()
                .is(ErrorCode::RunState)
        );
    }
}

mod the_work_directorys_digest {
    use pretty_assertions::assert_eq;

    use super::*;

    async fn digest(work: &Path) -> Result<String> {
        digest_feedback_work(work.to_str().unwrap()).await
    }

    #[tokio::test(flavor = "local")]
    async fn is_the_same_for_the_same_content_and_changes_with_any_content_type_mode_or_entry() {
        let repository = Repository::new();
        let (_parent, work) = repository.work().await;
        let base = digest(&work).await.unwrap();
        // The digest the TypeScript gives for the same directory.
        assert_eq!(
            base,
            "sha256:219bbce5f1fae9912b11861b69ac49e4621c3d3b0afbd6582cd0380331ef4617"
        );
        let (_parent, again) = repository.work().await;
        assert_eq!(digest(&again).await.unwrap(), base);
        let changes: [Change; 5] = [
            |w| std::fs::write(w.join("a.txt"), "x\ny\n\n").unwrap(),
            |w| chmod(w.join("a.txt"), 0o755),
            |w| std::fs::write(w.join(".ignored"), "").unwrap(),
            |w| std::fs::create_dir(w.join("empty")).unwrap(),
            |w| relink("a.txt", w.join("link")),
        ];
        for change in changes {
            let (_parent, work) = repository.work().await;
            change(&work);
            assert_ne!(digest(&work).await.unwrap(), base);
        }
    }

    #[tokio::test(flavor = "local")]
    async fn refuses_an_entry_that_is_not_a_file_directory_or_link() {
        let work = temp();
        let made = Command::new("mkfifo").arg(work.path().join("pipe")).status().unwrap();
        assert!(made.success());
        let error = digest(work.path()).await.unwrap_err();
        assert!(error.is(ErrorCode::RunState));
        assert_eq!(
            error.message(),
            "the work directory holds pipe, which is neither a file, a directory nor a link"
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "local")]
    async fn refuses_a_name_that_is_not_utf_8() {
        use std::os::unix::ffi::OsStrExt as _;
        let work = temp();
        std::fs::write(work.path().join(std::ffi::OsStr::from_bytes(b"bad\xff")), "").unwrap();
        let error = digest(work.path()).await.unwrap_err();
        assert_eq!(error.message(), "the work directory holds a name that is not UTF-8");
        // The first entry that cannot be bound is the one named.
        let made = Command::new("mkfifo").arg(work.path().join("a")).status().unwrap();
        assert!(made.success());
        let error = digest(work.path()).await.unwrap_err();
        assert_eq!(
            error.message(),
            "the work directory holds a, which is neither a file, a directory nor a link"
        );
    }

    #[tokio::test(flavor = "local")]
    async fn says_what_cannot_be_read_as_node_does() {
        let work = temp();
        let gone = work.path().join("gone");
        let path = gone.to_str().unwrap();
        let error = digest(&gone).await.unwrap_err();
        assert_eq!(
            error.message(),
            format!("ENOENT: no such file or directory, scandir '{path}'")
        );
        let entry = Walked {
            r#type: EntryType::File,
            content: Content::File(path.to_owned()),
            size: 0,
        };
        let error = hash_of::<sha2::Sha256>(&entry, "").unwrap_err();
        assert_eq!(
            error.message(),
            format!("ENOENT: no such file or directory, open '{path}'")
        );
    }
}

fn root(path: &str, link: Option<&str>) -> FeedbackVerifyHostRoot {
    FeedbackVerifyHostRoot {
        path: path.to_owned(),
        link: link.map(str::to_owned),
    }
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|&value| value.to_owned()).collect()
}

mod scratch_directories_in_the_work_directory {
    use pretty_assertions::assert_eq;

    use super::*;

    async fn prepare(repository: &Repository, work: &Path, scratch: &[&str]) -> Result<()> {
        let snapshot: (&dyn FeedbackTreeGit, &str) = (repository, &repository.tree);
        prepare_feedback_scratch(work.to_str().unwrap(), &strings(scratch), Some(snapshot)).await
    }

    async fn digest(work: &Path) -> String {
        digest_feedback_work(work.to_str().unwrap()).await.unwrap()
    }

    #[tokio::test(flavor = "local")]
    async fn are_made_empty_where_nothing_is_beside_the_tree_and_are_in_the_digest() {
        let repository = Repository::new();
        let (_parent, work) = repository.work().await;
        let before = digest(&work).await;
        prepare(&repository, &work, &[]).await.unwrap();
        assert_eq!(digest(&work).await, before);
        std::fs::create_dir_all(work.join("node_modules/.vite")).unwrap();
        let scratch = ["node_modules/.vite", "node_modules/.vite-temp", "src/coverage"];
        prepare(&repository, &work, &scratch).await.unwrap();
        for path in scratch {
            assert_eq!(names(&work.join(path)), [""; 0], "{path}");
        }
        repository.prove(&work, TreeProof::Tracked).await.unwrap();
        // The digest the TypeScript gives for the same directory.
        assert_eq!(
            digest(&work).await,
            "sha256:67984cad0cedf0e29141b2d60624c2ebb46710857f2ce60378a051e575c4cc92"
        );
    }

    #[tokio::test(flavor = "local")]
    async fn never_hide_an_input_and_are_never_reached_through_a_link() {
        let repository = Repository::new();
        let (_parent, work) = repository.work().await;
        let outside = temp();
        symlink(outside.path(), work.join("out")).unwrap();
        std::fs::create_dir(work.join("built")).unwrap();
        std::fs::write(work.join("built/x.js"), "1").unwrap();
        let tracked = |path: &str| format!("the verify scratch directory {path} holds files the snapshot tracks");
        let not_directory = |path: &str| {
            format!("the verify scratch directory {path} is, or is reached through, something else than a directory")
        };
        let cases = [
            ("src", tracked("src")),
            ("src/deep", tracked("src/deep")),
            ("a.txt", tracked("a.txt")),
            ("a.txt/x", not_directory("a.txt/x")),
            ("link", tracked("link")),
            ("out", not_directory("out")),
            ("out/x", not_directory("out/x")),
            (
                "built",
                "the verify scratch directory built is not empty after prepare; a verify command would not see it"
                    .to_owned(),
            ),
            (
                "../x",
                "the verify scratch directory is not acceptable: ../x is not a normal path relative to the work \
                 directory"
                    .to_owned(),
            ),
            (
                ".git",
                "the verify scratch directory is not acceptable: .git names .git".to_owned(),
            ),
        ];
        for (path, message) in cases {
            let error = prepare(&repository, &work, &[path]).await.unwrap_err();
            assert!(error.is(ErrorCode::RunState), "{path}");
            assert_eq!(error.message(), message);
        }
        assert_eq!(names(outside.path()), [""; 0]);
    }
}

mod reading_a_probe {
    use pretty_assertions::assert_eq;

    use super::*;

    const NET: &str = "Inter-|   Receive\n face |bytes\n    lo: 0 0\n";

    fn isolation() -> FeedbackVerifyIsolation {
        FeedbackVerifyIsolation {
            bubblewrap: "/usr/bin/bwrap".to_owned(),
            version: "bubblewrap 0.9.0".to_owned(),
            host_roots: vec![
                root("/usr", None),
                root("/bin", Some("usr/bin")),
                root("/etc/ld.so.cache", None),
            ],
            covered: vec!["/usr/local".to_owned()],
            scratch: Vec::new(),
        }
    }

    fn mount(point: &str, options: &str) -> String {
        format!("1 0 0:1 / {point} {options} - tmpfs tmpfs rw")
    }

    fn good() -> Vec<String> {
        vec![
            mount("/", "ro,nosuid"),
            mount("/usr", "ro,relatime"),
            mount("/usr/local", "ro,relatime"),
            mount("/etc/ld.so.cache", "ro,relatime"),
            mount(FEEDBACK_VERIFY_WORK, "ro,nosuid"),
        ]
    }

    fn problem_of(exit_code: i64, stdout: String) -> Option<String> {
        problem_for(&isolation(), exit_code, stdout)
    }

    fn problem_for(isolation: &FeedbackVerifyIsolation, exit_code: i64, stdout: String) -> Option<String> {
        let result = FeedbackIsolatedResult {
            exit_code,
            stdout,
            stderr: String::new(),
            duration_ms: 1,
        };
        feedback_probe_problem(isolation, &result)
    }

    fn problem(mounts: &[String], devices: &str) -> Option<String> {
        problem_of(0, format!("{}\n---\n{devices}", mounts.join("\n")))
    }

    #[test]
    fn accepts_read_only_work_root_and_host_roots_with_loopback_alone() {
        let scratch = ["/tmp", "/orrery/home", "/proc", "/dev/pts"].map(|point| mount(point, "rw"));
        assert_eq!(problem(&[good(), scratch.to_vec()].concat(), NET), None);
    }

    #[test]
    fn holds_each_scratch_directory_to_a_writable_tmpfs_and_accepts_none_that_was_not_asked_for() {
        let point = format!("{FEEDBACK_VERIFY_WORK}/coverage");
        let asked = FeedbackVerifyIsolation {
            scratch: strings(&["coverage"]),
            ..isolation()
        };
        let problem = |isolation: &FeedbackVerifyIsolation, more: Option<String>| {
            let mounts: Vec<String> = good().into_iter().chain(more).collect();
            problem_for(isolation, 0, format!("{}\n---\n{NET}", mounts.join("\n")))
        };
        assert_eq!(problem(&asked, Some(mount(&point, "rw,nosuid"))), None);
        // An optional field before the `-` does not hide the type.
        let shared = format!("1 0 0:1 / {point} rw shared:7 - tmpfs tmpfs rw");
        assert_eq!(problem(&asked, Some(shared)), None);
        let refused = format!("the probe's mount table does not show {point} as writable scratch");
        let of_the_host = format!("1 0 0:1 /x {point} rw - ext4 /dev/vda rw");
        let without_type = format!("1 0 0:1 / {point} rw");
        for mounted in [None, Some(mount(&point, "ro")), Some(of_the_host), Some(without_type)] {
            assert_eq!(problem(&asked, mounted).unwrap(), refused);
        }
        assert_eq!(
            problem(&isolation(), Some(mount(&point, "rw"))).unwrap(),
            format!("the probe's mount table shows {point}, which a verify command is not given")
        );
    }

    #[test]
    fn refuses_anything_else() {
        let swapped = |point: &str, by: Option<&str>| {
            let mut mounts = good();
            mounts.retain(|line| line.split(' ').nth(4) != Some(point));
            mounts.extend(by.map(|options| mount(point, options)));
            problem(&mounts, NET).unwrap()
        };
        assert_eq!(problem_of(3, String::new()).unwrap(), "the probe exited 3");
        let not_read_only = |point: &str| format!("the probe's mount table does not show {point} read-only");
        assert_eq!(
            swapped(FEEDBACK_VERIFY_WORK, Some("rw")),
            not_read_only(FEEDBACK_VERIFY_WORK)
        );
        assert_eq!(swapped("/", Some("rw")), not_read_only("/"));
        assert_eq!(swapped("/usr", None), not_read_only("/usr"));
        assert_eq!(swapped("/usr/local", None), not_read_only("/usr/local"));
        // A mount of the host's that a verify command is not given, read-only or not.
        for extra in ["/etc", "/opt", "/home/someone", "/var/lib/secrets"] {
            let mounts = [good(), vec![mount(extra, "ro")]].concat();
            assert_eq!(
                problem(&mounts, NET).unwrap(),
                format!("the probe's mount table shows {extra}, which a verify command is not given")
            );
        }
        assert_eq!(
            problem(&good(), &format!("{NET}  eth0: 1 2\n")).unwrap(),
            "the probe's namespace has a network device besides loopback"
        );
        assert_eq!(
            problem_of(0, good().join("\n")).unwrap(),
            "the probe gave no network table"
        );
    }

    #[test]
    fn a_command_gets_the_arguments_the_typescript_gives_it() {
        let isolation = FeedbackVerifyIsolation {
            host_roots: [isolation().host_roots, vec![root("/opt/node", None)]].concat(),
            ..isolation()
        };
        let command = |writable: bool, env: &[(&str, &str)], argv: &[&str]| FeedbackIsolatedCommand {
            work: "/w".to_owned(),
            writable,
            argv: argv.iter().map(|&arg| arg.to_owned()).collect(),
            env: Some(env.iter().map(|&(n, v)| (n.to_owned(), v.to_owned())).collect()),
            ..FeedbackIsolatedCommand::default()
        };
        let namespaces = "--unshare-user --unshare-ipc --unshare-pid --unshare-net --unshare-uts --unshare-cgroup-try \
                          --disable-userns --die-with-parent --new-session --cap-drop ALL --clearenv";
        let host = "--ro-bind /usr /usr --symlink usr/bin /bin --tmpfs /usr/local \
                    --ro-bind /etc/ld.so.cache /etc/ld.so.cache --ro-bind /opt/node /opt/node --proc /proc --dev /dev \
                    --tmpfs /tmp --dir /orrery --tmpfs /orrery/home";
        let closed = "--remount-ro /usr/local --remount-ro / --chdir /orrery/work --";
        assert_eq!(
            feedback_isolated_args(&isolation, &command(false, &[("A", "1"), ("B", "2")], &["x", "-y"])).join(" "),
            format!("{namespaces} --setenv A 1 --setenv B 2 {host} --ro-bind /w /orrery/work {closed} x -y")
        );
        assert_eq!(
            feedback_isolated_args(&isolation, &command(true, &[], &["x"])).join(" "),
            format!("{namespaces} {host} --bind /w /orrery/work {closed} x")
        );
        // Scratch lies over the read-only work directory. Prepare writes the directory itself.
        let isolation = FeedbackVerifyIsolation {
            scratch: strings(&["deps/.tmp", "coverage"]),
            ..isolation
        };
        let scratch = "--tmpfs /orrery/work/deps/.tmp --tmpfs /orrery/work/coverage";
        assert_eq!(
            feedback_isolated_args(&isolation, &command(false, &[], &["x"])).join(" "),
            format!("{namespaces} {host} --ro-bind /w /orrery/work {scratch} {closed} x")
        );
        assert_eq!(
            feedback_isolated_args(&isolation, &command(true, &[], &["x"])).join(" "),
            format!("{namespaces} {host} --bind /w /orrery/work {closed} x")
        );
    }
}

mod a_toolchain_directory {
    use pretty_assertions::assert_eq;

    use super::*;

    #[tokio::test(flavor = "local")]
    async fn is_never_a_private_or_whole_root_nor_above_or_inside_a_private_one_nor_reached_through_a_link() {
        let (home, tmp) = (os::homedir().unwrap(), os::tmpdir());
        let nvm = format!("{home}/.nvm");
        let refused = [
            "/",
            "/etc",
            "/etc/ssl",
            "/opt",
            "/usr",
            "/usr/local",
            "/usr/local/etc",
            "/var",
            "/var/lib/app",
            "/run/user",
            "/home",
            "/root",
            &home,
            &nvm,
            &tmp,
            "relative/bin",
            "/usr/bin/",
            "/usr/../etc",
        ];
        for path in refused {
            assert!(feedback_toolchain_problem(path).await.unwrap().is_some(), "{path}");
        }
        assert_eq!(feedback_toolchain_problem("/usr/bin").await.unwrap(), None);
        // A path through a link is not the directory's own.
        if std::fs::symlink_metadata("/bin").is_ok_and(|info| info.is_symlink()) {
            assert_eq!(
                feedback_toolchain_problem("/bin").await.unwrap().as_deref(),
                Some("/bin is not a directory's own path")
            );
        }
        // A file is not a directory.
        assert!(feedback_toolchain_problem("/usr/bin/env").await.unwrap().is_some());
    }
}

mod commands_in_a_namespace_on_bound_inputs {
    use pretty_assertions::assert_eq;

    use super::*;

    fn required() -> bool {
        std::env::var("ORRERY_REQUIRE_VERIFY_ISOLATION").is_ok_and(|value| value == "1")
    }

    /// Node's install directory, as the toolchain it gives (`/opt/hostedtoolcache/node/24.x/x64`), when
    /// it is one a verify command may be given.
    async fn toolchain() -> Option<String> {
        let path = std::env::var_os("PATH")?;
        let node = std::env::split_paths(&path)
            .map(|dir| dir.join("node"))
            .find(|node| node.is_file())?;
        let install = node.canonicalize().ok()?.parent()?.parent()?.to_str()?.to_owned();
        let problem = feedback_toolchain_problem(&install).await.unwrap();
        problem.is_none().then_some(install)
    }

    /// What this host offers. `None`: the case cannot run here, which the workflow that requires it
    /// does not accept.
    async fn offered() -> Option<FeedbackVerifyIsolation> {
        let toolchain: Vec<String> = toolchain().await.into_iter().collect();
        let isolation = system_feedback_verify_isolation(&toolchain, &[]).await.unwrap();
        assert!(isolation.is_some() || !required(), "this host offers no isolation");
        isolation
    }

    fn command(work: &Path, writable: bool, argv: &[&str]) -> FeedbackIsolatedCommand {
        FeedbackIsolatedCommand {
            work: work.to_str().unwrap().to_owned(),
            writable,
            argv: argv.iter().map(|&arg| arg.to_owned()).collect(),
            ..FeedbackIsolatedCommand::default()
        }
    }

    async fn shell(isolation: &FeedbackVerifyIsolation, work: &Path, script: &str) -> FeedbackIsolatedResult {
        let command = command(work, false, &["/bin/sh", "-c", script]);
        run_feedback_isolated(isolation, command).await.unwrap()
    }

    #[tokio::test(flavor = "local")]
    async fn fails_when_bubblewrap_cannot_be_started_nothing_ran() {
        let missing = FeedbackVerifyIsolation {
            bubblewrap: "/nonexistent/bwrap".to_owned(),
            version: String::new(),
            host_roots: Vec::new(),
            covered: Vec::new(),
            scratch: Vec::new(),
        };
        let work = temp();
        let error = run_feedback_isolated(&missing, command(work.path(), false, &["/bin/true"]))
            .await
            .unwrap_err();
        assert!(error.is(ErrorCode::RunState));
        assert_eq!(
            error.message(),
            "bubblewrap could not be started: spawn /nonexistent/bwrap ENOENT"
        );
        for argv in [&[][..], &[""]] {
            let error = run_feedback_isolated(&missing, command(work.path(), false, argv))
                .await
                .unwrap_err();
            assert_eq!(error.message(), "an isolated command needs a command");
        }
    }

    #[tokio::test(flavor = "local")]
    async fn reads_the_work_directory_but_cannot_write_it_and_gets_scratch_that_does_not_last() {
        let Some(isolation) = offered().await else { return };
        let work = temp();
        std::fs::write(work.path().join("in.txt"), "bound\n").unwrap();
        let home = std::env::var("HOME").unwrap_or_else(|_| "/root".to_owned());
        // `CARGO_MANIFEST_DIR` stands for whatever the daemon's environment holds.
        assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some() || !required());
        let script = [
            "cat in.txt",
            "( : > out.txt ) 2>/dev/null && echo wrote-work",
            r#": > "$HOME/h" && echo home"#,
            r#": > "$TMPDIR/t" && echo tmp"#,
            r#"echo "home=$HOME tmp=$TMPDIR secret=${CARGO_MANIFEST_DIR:-none}""#,
            &format!(r#"test -e "{home}"/. && echo saw-home"#),
            &format!(r#"test -e "{}" && echo saw-host-work"#, work.path().display()),
            "true",
        ]
        .join("\n");
        let first = shell(&isolation, work.path(), &script).await;
        assert_eq!(first.exit_code, 0);
        assert_eq!(
            first.stdout,
            "bound\nhome\ntmp\nhome=/orrery/home tmp=/tmp secret=none\n"
        );
        // Scratch is the namespace's own: nothing of the first run is there for the second.
        let second = shell(&isolation, work.path(), r#"{ ls -A "$HOME"; ls -A /tmp; } | wc -l"#).await;
        assert_eq!(second.stdout.trim(), "0");
        assert_eq!(names(work.path()), ["in.txt"]);
    }

    #[tokio::test(flavor = "local")]
    async fn gives_each_command_its_scratch_directories_empty_and_writes_nothing_of_them_to_the_host() {
        if offered().await.is_none() {
            return;
        }
        let toolchain: Vec<String> = toolchain().await.into_iter().collect();
        let scratch = strings(&["deps/.tmp", "coverage"]);
        let isolation = system_feedback_verify_isolation(&toolchain, &scratch).await.unwrap();
        let isolation = isolation.expect("offered with scratch as without");
        assert_eq!(isolation.scratch, scratch);
        let work = temp();
        std::fs::create_dir(work.path().join("deps")).unwrap();
        std::fs::write(work.path().join("deps/x"), "bound\n").unwrap();
        let path = work.path().to_str().unwrap();
        prepare_feedback_scratch(path, &scratch, None).await.unwrap();
        let before = digest_feedback_work(path).await.unwrap();
        let script = [
            "ls -A deps/.tmp coverage | grep -v : | grep .",
            ": > deps/.tmp/t && : > coverage/c && echo wrote-scratch",
            "( : > deps/y ) 2>/dev/null && echo wrote-deps",
            "( : > y ) 2>/dev/null && echo wrote-work",
            "cat deps/x",
        ]
        .join("\n");
        for _ in 0..2 {
            let result = shell(&isolation, work.path(), &script).await;
            assert_eq!((result.exit_code, &*result.stdout), (0, "wrote-scratch\nbound\n"));
        }
        assert_eq!(digest_feedback_work(path).await.unwrap(), before);
    }

    #[tokio::test(flavor = "local")]
    async fn lets_prepare_write_the_work_directory_and_ends_everything_it_started() {
        let Some(isolation) = offered().await else { return };
        let work = temp();
        let script = "mkdir deps && echo 1 > deps/x; (sleep 1; echo late > late.txt) & exit 0";
        let command = command(work.path(), true, &["/bin/sh", "-c", script]);
        let result = run_feedback_isolated(&isolation, command).await.unwrap();
        assert_eq!(result.exit_code, 0);
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(names(work.path()), ["deps"]);
    }

    #[tokio::test(flavor = "local")]
    async fn shows_a_command_none_of_the_hosts_private_places_a_marker_in_each_is_unreadable() {
        let Some(isolation) = offered().await else { return };
        // A marker this test can make, and those the workflow made where only root may write
        // (`/etc`, `/opt`, `/usr/local/etc`), named in ORRERY_VERIFY_HOST_MARKERS.
        let scratch = temp();
        let own = scratch.path().join("marker");
        std::fs::write(&own, "host-private").unwrap();
        let named = std::env::var("ORRERY_VERIFY_HOST_MARKERS").unwrap_or_default();
        let named: Vec<&str> = named.split(':').filter(|path| !path.is_empty()).collect();
        assert!(!required() || !named.is_empty());
        let mut script = Vec::new();
        for path in named.into_iter().chain([own.to_str().unwrap()]) {
            assert!(std::fs::read_to_string(path).unwrap().contains("host-private"));
            script.push(format!(r#"cat "{path}" 2>/dev/null && echo "read {path}""#));
        }
        script
            .push("for dir in /etc /opt /usr/local; do echo \"$dir:\"; ls -A $dir 2>/dev/null; done; true".to_owned());
        let work = temp();
        let result = shell(&isolation, work.path(), &script.join("\n")).await;
        assert!(!result.stdout.contains("host-private"));
        // `/etc` holds only the linker's and alternatives' entries; `/opt` only the toolchain's path;
        // `/usr/local` nothing.
        let (etc, rest) = result.stdout.split_once("/opt:\n").unwrap();
        let (opt, local) = rest.split_once("/usr/local:\n").unwrap();
        for entry in etc.strip_prefix("/etc:\n").unwrap().lines() {
            let given = ["ld.so.cache", "ld.so.conf", "ld.so.conf.d", "alternatives", "localtime"];
            assert!(given.contains(&entry), "{entry}");
        }
        let toolchain = toolchain().await.unwrap_or_default();
        for entry in opt.lines() {
            assert!(toolchain.starts_with(&format!("/opt/{entry}")), "{entry}");
        }
        assert_eq!(local, "");
    }

    #[tokio::test(flavor = "local")]
    async fn has_no_network_but_loopback() {
        let Some(isolation) = offered().await else { return };
        let work = temp();
        let script = "tail -n +3 /proc/net/dev | cut -d: -f1 | tr -d ' '";
        assert_eq!(shell(&isolation, work.path(), script).await.stdout, "lo\n");
    }

    #[tokio::test(flavor = "local")]
    async fn gives_a_command_past_its_deadline_the_timeout_exit_and_fails_a_stop_once_it_ended() {
        let Some(isolation) = offered().await else { return };
        let work = temp();
        let sleep = command(work.path(), false, &["/bin/sleep", "30"]);
        let slow = FeedbackIsolatedCommand {
            timeout_ms: Some(300),
            ..sleep.clone()
        };
        let slow = run_feedback_isolated(&isolation, slow).await.unwrap();
        assert_eq!(slow.exit_code, FEEDBACK_ISOLATED_TIMEOUT_EXIT);
        assert_eq!(slow.stderr, "\n[orrery] stopped at its deadline");
        let stop = AbortController::new();
        let stopped = FeedbackIsolatedCommand {
            signal: Some(stop.signal()),
            ..sleep
        };
        let abort = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            stop.abort("stopped");
        };
        let (error, ()) = tokio::join!(run_feedback_isolated(&isolation, stopped), abort);
        let error = error.unwrap_err();
        assert!(error.is(ErrorCode::Cancelled));
        assert_eq!(error.message(), "stopped");
        assert_eq!(error.detail("cancel"), Some(&json!("confirmed")));
    }

    #[tokio::test(flavor = "local")]
    async fn keeps_the_first_mebibyte_of_a_stream_and_the_exit_code_of_the_command() {
        let Some(isolation) = offered().await else { return };
        let work = temp();
        let result = shell(
            &isolation,
            work.path(),
            "head -c 3000000 /dev/zero | tr '\\0' a; exit 7",
        )
        .await;
        assert_eq!(result.exit_code, 7);
        assert_eq!(result.stdout.len(), FEEDBACK_ISOLATED_OUTPUT_CAP);
    }
}
