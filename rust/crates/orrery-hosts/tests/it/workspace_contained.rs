//! What every way to read a file of a run's workspace must hold to (#2539): over this machine and over
//! an SSH host's `python3` helper in `workspace_read`, and over a real sshd in orrery-daemon's
//! `workspace_read_ssh`. Real files, links, FIFOs and devices.
//!
//! From packages/agents/test/workspace-read-2539.test.ts.

use std::cell::{Cell, RefCell};
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::{FileExt as _, symlink};
use std::os::unix::net::UnixListener;
use std::process::{Command, Stdio};

use async_trait::async_trait;
use orrery_base::{OrreryError, Result};
use orrery_contracts::agents::{
    WorkspaceCopy, WorkspaceCopyRequest, WorkspacePieces, WorkspaceReads, WorkspaceRefusal,
};
use orrery_testkit::TempWorkspace;
use pretty_assertions::assert_eq;

pub const MIB: usize = 1_048_576;

/// A workspace `ws`, and beside it a folder `outside` that nothing may be read from.
pub struct Bed(pub TempWorkspace);

impl Bed {
    pub fn new() -> Self {
        let dir = TempWorkspace::new();
        dir.write("ws/a.txt", "inside");
        dir.write("ws/src/b.txt", "deeper");
        dir.write("outside/secret.txt", "SECRET");
        Bed(dir)
    }

    pub fn p(&self, path: &str) -> String {
        self.0.join(path).to_str().unwrap().to_owned()
    }

    pub fn write(&self, path: &str, bytes: impl AsRef<[u8]>) {
        fs::write(self.p(path), bytes).unwrap();
    }

    /// The name `at` in the bed, leading to `target` as it is given.
    pub fn link(&self, target: &str, at: &str) {
        symlink(target, self.p(at)).unwrap();
    }

    pub fn request(&self, path: &str) -> WorkspaceCopyRequest {
        WorkspaceCopyRequest {
            root: self.p("ws"),
            root_may_be_link: false,
            path: path.to_owned(),
            refuse: Vec::new(),
            max_bytes: 8 * MIB as u64,
            known: None,
        }
    }

    pub fn refusing(&self, path: &str, refuse: &[&str]) -> WorkspaceCopyRequest {
        WorkspaceCopyRequest {
            refuse: refuse.iter().map(|path| self.p(path)).collect(),
            ..self.request(path)
        }
    }
}

/// Keeps every piece, and acts at the first.
#[derive(Default)]
pub struct Kept<'a> {
    pub bytes: RefCell<Vec<u8>>,
    pieces: Cell<usize>,
    at_first: Option<&'a dyn Fn()>,
}

#[async_trait(?Send)]
impl WorkspacePieces for Kept<'_> {
    async fn write(&self, piece: &[u8]) -> Result<()> {
        self.bytes.borrow_mut().extend_from_slice(piece);
        if self.pieces.replace(self.pieces.get() + 1) == 0
            && let Some(act) = self.at_first
        {
            act();
        }
        Ok(())
    }
}

/// What `reads` answers, and the text it gave.
pub async fn copied(reads: &dyn WorkspaceReads, what: &WorkspaceCopyRequest) -> (WorkspaceCopy, String) {
    let kept = Kept::default();
    let result = reads.copy(what, &kept).await.unwrap();
    (result, String::from_utf8(kept.bytes.take()).unwrap())
}

/// Refused, for `reason`, and not a byte given.
pub async fn expect_refused(reads: &dyn WorkspaceReads, what: &WorkspaceCopyRequest, reason: WorkspaceRefusal) {
    let expected = (WorkspaceCopy::Refused { reason }, String::new());
    assert_eq!(copied(reads, what).await, expected, "{}", what.path);
}

pub async fn gives_a_files_exact_bytes(reads: &dyn WorkspaceReads) {
    let bed = Bed::new();
    let every_byte: Vec<u8> = (0..3 * MIB + 17).map(|i| (i * 31 % 256) as u8).collect();
    bed.write("ws/big é.bin", &every_byte);
    bed.write("ws/empty", "");
    bed.link("src/b.txt", "ws/inner-link");
    bed.link(&bed.p("ws/src"), "ws/inner-dir");
    let kept = Kept::default();
    let result = reads.copy(&bed.request("big é.bin"), &kept).await.unwrap();
    let WorkspaceCopy::Copied { size, path, .. } = result else {
        panic!("{result:?}")
    };
    assert_eq!((size, path.as_str()), (every_byte.len() as u64, "big é.bin"));
    assert!(kept.bytes.take() == every_byte);
    // By relative and absolute path, and through a link that stays inside.
    let absolute = bed.p("ws/src/b.txt");
    for (asked, found, content) in [
        ("a.txt", "a.txt", "inside"),
        ("./src/../a.txt", "a.txt", "inside"),
        (&absolute, "src/b.txt", "deeper"),
        ("inner-link", "src/b.txt", "deeper"),
        ("inner-dir/b.txt", "src/b.txt", "deeper"),
        ("empty", "empty", ""),
    ] {
        let (result, text) = copied(reads, &bed.request(asked)).await;
        let WorkspaceCopy::Copied { size, path, .. } = result else {
            panic!("{asked}: {result:?}")
        };
        assert_eq!(
            (path.as_str(), size, text.as_str()),
            (found, content.len() as u64, content)
        );
    }
}

/// Whether or not it exists, and it is never opened.
pub async fn refuses_what_is_outside(reads: &dyn WorkspaceReads) {
    let bed = Bed::new();
    bed.link(&bed.p("outside/secret.txt"), "ws/link");
    bed.link("../outside/secret.txt", "ws/relative-link");
    bed.link(&bed.p("outside/nothing"), "ws/dangling");
    bed.link(&bed.p("outside"), "ws/out");
    bed.link("link", "ws/chain");
    bed.link("/dev/zero", "ws/device");
    bed.link("/", "ws/everything");
    bed.write("ws-other", "SECRET");
    let climbing = format!("{}/../outside/secret.txt", bed.p("ws"));
    let everything = format!("everything{}", bed.p("outside/secret.txt"));
    for path in [
        "../outside/secret.txt",
        "../outside/nothing",
        "src/../../outside/secret.txt",
        "../ws-other",
        "..",
        &bed.p("outside/secret.txt"),
        &bed.p("outside/nothing"),
        &bed.p("ws-other"),
        &climbing,
        "/etc/passwd",
        "/no/such/file",
        "link",
        "relative-link",
        "out/secret.txt",
        "chain",
        "device",
        &everything,
    ] {
        expect_refused(reads, &bed.request(path), WorkspaceRefusal::Outside).await;
    }
    // What is not there is not said to be outside.
    for path in ["dangling", "out/nothing"] {
        expect_refused(reads, &bed.request(path), WorkspaceRefusal::Missing).await;
    }
}

fn ran(program: &str, args: &[&str]) -> bool {
    let mut command = Command::new(program);
    command.args(args).stderr(Stdio::null());
    command.status().unwrap().success()
}

pub async fn refuses_what_is_no_ordinary_file_without_waiting_on_one(reads: &dyn WorkspaceReads) {
    let bed = Bed::new();
    assert!(ran("mkfifo", &[&bed.p("ws/fifo")]));
    let _socket = UnixListener::bind(bed.p("ws/socket")).unwrap();
    for path in ["src", "fifo", "socket"] {
        expect_refused(reads, &bed.request(path), WorkspaceRefusal::NotAFile).await;
    }
    expect_refused(reads, &bed.request("."), WorkspaceRefusal::Outside).await;
    expect_refused(reads, &bed.request("nothing"), WorkspaceRefusal::Missing).await;
    expect_refused(reads, &bed.request("a.txt/below"), WorkspaceRefusal::Missing).await;
    if ran("mknod", &[&bed.p("ws/zero"), "c", "1", "5"]) {
        expect_refused(reads, &bed.request("zero"), WorkspaceRefusal::NotAFile).await;
    } else {
        eprintln!("not run: this account cannot make a device");
    }
}

/// In the workspace and through links.
pub async fn refuses_the_locations_it_is_told_to(reads: &dyn WorkspaceReads) {
    let bed = Bed::new();
    for secret in [
        "ws/auth/credentials.json",
        "ws/.orrery/runs/log",
        "ws/orrery.config.yaml",
        "ws/orrery.config.yaml.123.tmp",
    ] {
        bed.0.write(secret, "SECRET");
    }
    bed.write("ws/orrery.config.yaml.md", "a note");
    bed.link("auth/credentials.json", "ws/to-auth");
    bed.link(".orrery", "ws/to-store");
    bed.link("orrery.config.yaml", "ws/to-config");
    // Named through a link of its own: the location is what it leads to.
    bed.link(&bed.p("ws"), "config-dir");
    let refuse = [
        "config-dir/auth",
        "config-dir/.orrery",
        "config-dir/orrery.config.yaml",
        "config-dir/orrery.permissions.json",
    ];
    for path in [
        "auth/credentials.json",
        ".orrery/runs/log",
        "orrery.config.yaml",
        "orrery.config.yaml.123.tmp",
        "to-auth",
        "to-store/runs/log",
        "to-config",
    ] {
        expect_refused(reads, &bed.refusing(path, &refuse), WorkspaceRefusal::Protected).await;
    }
    for (path, content) in [("orrery.config.yaml.md", "a note"), ("a.txt", "inside")] {
        assert_eq!(copied(reads, &bed.refusing(path, &refuse)).await.1, content);
    }
}

/// For every path once the workspace is not there, and for a link in its place.
pub async fn answers_gone(reads: &dyn WorkspaceReads) {
    let bed = Bed::new();
    let gone = || (WorkspaceCopy::Gone, String::new());
    for root in ["nowhere", "ws/a.txt"] {
        for path in ["a.txt", "nothing", "../outside/secret.txt", "/etc/passwd"] {
            let what = WorkspaceCopyRequest {
                root: bed.p(root),
                ..bed.request(path)
            };
            assert_eq!(copied(reads, &what).await, gone(), "{root} {path}");
        }
    }
    bed.link(&bed.p("ws"), "linked");
    let at_link = |path: &str| WorkspaceCopyRequest {
        root: bed.p("linked"),
        ..bed.request(path)
    };
    assert_eq!(copied(reads, &at_link("a.txt")).await, gone());
    // A folder a person configured may be a link, and what it leads to is then the workspace.
    let chosen = |path: &str| WorkspaceCopyRequest {
        root_may_be_link: true,
        ..at_link(path)
    };
    for path in ["a.txt", &bed.p("linked/a.txt"), &bed.p("ws/a.txt")] {
        assert_eq!(copied(reads, &chosen(path)).await.1, "inside", "{path}");
    }
    expect_refused(reads, &chosen(&bed.p("outside/secret.txt")), WorkspaceRefusal::Outside).await;
}

/// When the file is rewritten, cut or grown while it is copied.
pub async fn says_changed(reads: &dyn WorkspaceReads) {
    let bed = Bed::new();
    let file = bed.p("ws/busy.bin");
    let writing = |append: bool| {
        let mut options = fs::OpenOptions::new();
        options.write(true).append(append);
        options.open(&file).unwrap()
    };
    // In place and of the same size, which a size does not show.
    let rewrite = || writing(false).write_all_at(&vec![b'B'; 3 * MIB], 0).unwrap();
    let cut = || writing(false).set_len(MIB as u64).unwrap();
    let grow = || writing(true).write_all(b"C").unwrap();
    for change in [&rewrite as &dyn Fn(), &cut, &grow] {
        fs::write(&file, vec![b'A'; 3 * MIB]).unwrap();
        let kept = Kept {
            at_first: Some(change),
            ..Kept::default()
        };
        let result = reads.copy(&bed.request("busy.bin"), &kept).await.unwrap();
        assert_eq!(result, WorkspaceCopy::Changed);
    }
    // One put in its place is another file: the open one is still whole, and is one version. The change
    // time moves when a file loses its name, so it may be said to have changed.
    fs::write(&file, vec![b'A'; 3 * MIB]).unwrap();
    bed.write("ws/next", vec![b'B'; 3 * MIB]);
    let replace = || fs::rename(bed.p("ws/next"), &file).unwrap();
    let kept = Kept {
        at_first: Some(&replace),
        ..Kept::default()
    };
    let result = reads.copy(&bed.request("busy.bin"), &kept).await.unwrap();
    assert!(
        matches!(result, WorkspaceCopy::Copied { .. } | WorkspaceCopy::Changed),
        "{result:?}"
    );
    assert!(kept.bytes.take().iter().all(|byte| *byte == b'A'));
}

pub async fn does_not_copy_a_file_over_the_limit(reads: &dyn WorkspaceReads) {
    let bed = Bed::new();
    bed.write("ws/large", vec![0; 1001]);
    let up_to = |max_bytes: u64| WorkspaceCopyRequest {
        max_bytes,
        ..bed.request("large")
    };
    let expected = (WorkspaceCopy::TooLarge { size: 1001 }, String::new());
    assert_eq!(copied(reads, &up_to(1000)).await, expected);
    let (result, _) = copied(reads, &up_to(1001)).await;
    assert!(matches!(result, WorkspaceCopy::Copied { size: 1001, .. }), "{result:?}");
}

/// Its error is the caller's own, and not one of the host.
pub async fn passes_on_what_its_caller_could_not_do_with_a_piece(reads: &dyn WorkspaceReads) {
    struct Full;
    #[async_trait(?Send)]
    impl WorkspacePieces for Full {
        async fn write(&self, _: &[u8]) -> Result<()> {
            Err(OrreryError::plain("no room"))
        }
    }
    let bed = Bed::new();
    let error = reads.copy(&bed.request("a.txt"), &Full).await.unwrap_err();
    assert!(!error.is_orrery());
    assert_eq!(error.message(), "no room");
    // The next one is served as if nothing had been.
    assert_eq!(copied(reads, &bed.request("a.txt")).await.1, "inside");
}
