//! Which paths of a run's workspace may be listed (#2544), the same set over every way there is: this
//! machine and an SSH host's `python3` helper. Real files, links, FIFOs and hard links; nothing is
//! opened for reading. A host that serves no file lists none.
//!
//! From packages/agents/test/workspace-look-2544.test.ts.

use std::rc::Rc;

use orrery_base::{ChildProcess, SpawnOptions};
use orrery_contracts::agents::{AgentHost as _, WorkspaceLook, WorkspaceLookRequest};
use orrery_hosts::SshHostOptions;
use orrery_hosts::workspace_look::look_at_workspace_files;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::workspace_contained::Bed;
use crate::workspace_read::{reads, ssh_host};

fn request(bed: &Bed, paths: &[&str]) -> WorkspaceLookRequest {
    WorkspaceLookRequest {
        root: bed.p("ws"),
        root_may_be_link: false,
        paths: paths.iter().map(|path| (*path).to_owned()).collect(),
        refuse: Vec::new(),
    }
}

#[cfg(target_os = "linux")]
mod on_linux {
    use std::fs;
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    use std::path::Path;
    use std::process::Command;
    use std::time::{Duration, UNIX_EPOCH};

    use orrery_contracts::agents::{WorkspaceEntry, WorkspaceReads};
    use orrery_testkit::TempWorkspace;
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::workspace_read::on_linux::on_every_way;

    async fn files(reads: &dyn WorkspaceReads, request: &WorkspaceLookRequest) -> Vec<Option<WorkspaceEntry>> {
        match reads.look(request).await.unwrap() {
            WorkspaceLook::Looked { files } => files,
            other => panic!("{other:?}"),
        }
    }

    /// Where the files listed are, in order.
    async fn listed(reads: &dyn WorkspaceReads, request: &WorkspaceLookRequest) -> Vec<Option<String>> {
        let files = files(reads, request).await;
        files.into_iter().map(|file| Some(file?.path)).collect()
    }

    fn none_and(paths: &[&str], more: &[&str]) -> Vec<Option<String>> {
        let more = more.iter().map(|path| Some((*path).to_owned()));
        paths.iter().map(|_| None).chain(more).collect()
    }

    /// tmpfs and Btrfs keep any time there is; another file system answers the nearest it has.
    #[test]
    fn keeps_a_time_past_what_a_date_holds_past_it() {
        on_every_way(async |reads| {
            let shared = Path::new("/dev/shm");
            let dir = match shared.is_dir() {
                true => TempWorkspace::within(shared),
                false => TempWorkspace::new(),
            };
            // Of the milliseconds of the last two, 64 bits would hold the part that is a date.
            for seconds in [1_u64, 8_640_000_000_001, i64::MAX as u64, 18_446_744_073_709_551] {
                let file = fs::File::create(dir.join("a.txt")).unwrap();
                file.set_modified(UNIX_EPOCH + Duration::from_secs(seconds)).unwrap();
                let kept = i128::from(file.metadata().unwrap().mtime()) * 1000;
                let request = WorkspaceLookRequest {
                    root: dir.path().to_str().unwrap().to_owned(),
                    root_may_be_link: false,
                    paths: vec!["a.txt".to_owned()],
                    refuse: Vec::new(),
                };
                let found = files(reads, &request).await;
                let changed_at = i128::from(found[0].as_ref().unwrap().changed_at);
                let last = i128::from(orrery_js::date::MAX_TIME);
                assert_eq!(changed_at.min(last + 1), kept.min(last + 1), "{seconds}");
            }
        });
    }

    #[test]
    fn answers_each_path_in_order_with_where_it_really_is_its_size_and_when_it_changed() {
        on_every_way(async |reads| {
            let bed = Bed::new();
            bed.write("ws/src/b.txt", "deeper!");
            bed.link("src", "ws/dir-link");
            let file = fs::OpenOptions::new().write(true).open(bed.p("ws/a.txt")).unwrap();
            file.set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000))
                .unwrap();
            let absolute = bed.p("ws/a.txt");
            let asked = [
                "src/b.txt",
                "nothing",
                "a.txt",
                &absolute,
                "dir-link/b.txt",
                "./src/../a.txt",
            ];
            let files = files(reads, &request(&bed, &asked)).await;
            let a = Some(WorkspaceEntry {
                path: "a.txt".to_owned(),
                size: 6,
                changed_at: 1_700_000_000_000,
            });
            let b = files[0].clone();
            let entry = b.as_ref().unwrap();
            assert_eq!((entry.path.as_str(), entry.size), ("src/b.txt", 7));
            assert_eq!(files, [b.clone(), None, a.clone(), a.clone(), b, a]);
            let none = WorkspaceLook::Looked { files: Vec::new() };
            assert_eq!(reads.look(&request(&bed, &[])).await.unwrap(), none);
        });
    }

    #[test]
    fn lists_nothing_outside_nothing_that_is_not_an_ordinary_file_and_waits_on_none() {
        on_every_way(async |reads| {
            let bed = Bed::new();
            assert!(Command::new("mkfifo").arg(bed.p("ws/fifo")).status().unwrap().success());
            bed.link("fifo", "ws/to-fifo");
            bed.link(&bed.p("outside/secret.txt"), "ws/link");
            bed.link(&bed.p("outside"), "ws/out");
            bed.link("/dev/zero", "ws/device");
            let paths = [
                "../outside/secret.txt",
                &bed.p("outside/secret.txt"),
                "/etc/passwd",
                "link",
                "out/secret.txt",
                "device",
                "fifo",
                "to-fifo",
                "src",
                ".",
                "a.txt/below",
            ];
            assert_eq!(listed(reads, &request(&bed, &paths)).await, none_and(&paths, &[]));
        });
    }

    #[test]
    fn leaves_out_the_refused_locations_by_place_and_through_links_and_lists_the_file_beside_them() {
        on_every_way(async |reads| {
            let bed = Bed::new();
            bed.0.write("ws/.orrery/runs/log", "SECRET");
            bed.write("ws/orrery.config.yaml", "SECRET");
            bed.write("ws/orrery.config.yaml.123.tmp", "SECRET");
            bed.write("ws/orrery.config.yaml.md", "a note");
            bed.link(".orrery", "ws/to-store");
            let refused = [
                ".orrery/runs/log",
                "to-store/runs/log",
                "orrery.config.yaml",
                "orrery.config.yaml.123.tmp",
            ];
            let what = WorkspaceLookRequest {
                refuse: ["ws/.orrery", "ws/orrery.config.yaml", "nowhere/at-all"]
                    .map(|path| bed.p(path))
                    .into(),
                ..request(&bed, &[&refused[..], &["orrery.config.yaml.md"]].concat())
            };
            assert_eq!(
                listed(reads, &what).await,
                none_and(&refused, &["orrery.config.yaml.md"])
            );
        });
    }

    #[test]
    fn leaves_out_a_hard_link_to_a_refused_file_and_not_another_hard_link_in_the_batch() {
        on_every_way(async |reads| {
            let bed = Bed::new();
            bed.0.write("store/record", "SECRET");
            fs::hard_link(bed.p("store/record"), bed.p("ws/harmless.txt")).unwrap();
            fs::hard_link(bed.p("ws/a.txt"), bed.p("ws/a-too.txt")).unwrap();
            let served = ["a.txt", "a-too.txt", "src/b.txt"];
            let what = WorkspaceLookRequest {
                refuse: vec![bed.p("store")],
                ..request(&bed, &[&["harmless.txt"][..], &served].concat())
            };
            assert_eq!(listed(reads, &what).await, none_and(&["harmless.txt"], &served));
        });
    }

    #[test]
    fn answers_gone_when_the_folder_is_not_there_and_for_a_link_in_place_of_one_orrery_made() {
        on_every_way(async |reads| {
            let bed = Bed::new();
            bed.link(&bed.p("ws"), "ws-link");
            let at = |root: &str| WorkspaceLookRequest {
                root: bed.p(root),
                ..request(&bed, &["a.txt"])
            };
            assert_eq!(reads.look(&at("nowhere")).await.unwrap(), WorkspaceLook::Gone);
            assert_eq!(reads.look(&at("ws-link")).await.unwrap(), WorkspaceLook::Gone);
            let chosen = WorkspaceLookRequest {
                root_may_be_link: true,
                ..at("ws-link")
            };
            assert_eq!(listed(reads, &chosen).await, none_and(&[], &["a.txt"]));
        });
    }

    #[test]
    fn leaves_out_a_file_this_account_may_not_read() {
        on_every_way(async |reads| {
            let bed = Bed::new();
            fs::set_permissions(bed.p("ws/a.txt"), fs::Permissions::from_mode(0o000)).unwrap();
            if fs::File::open(bed.p("ws/a.txt")).is_ok() {
                eprintln!("not run: this account may read everything");
                return;
            }
            assert_eq!(listed(reads, &request(&bed, &["a.txt"])).await, [None]);
        });
    }

    /// It could not be asked for by path.
    #[test]
    fn leaves_out_a_file_whose_name_is_not_text() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt as _;
        on_every_way(async |reads| {
            let bed = Bed::new();
            let name = OsStr::from_bytes(b"\xff\xfe.txt");
            fs::write(bed.0.join("ws").join(name), "odd").unwrap();
            std::os::unix::fs::symlink(name, bed.p("ws/to-odd")).unwrap();
            let expected = none_and(&["to-odd"], &["a.txt"]);
            assert_eq!(listed(reads, &request(&bed, &["to-odd", "a.txt"])).await, expected);
        });
    }
}

/// None, whatever the paths, on a host that serves no file of a workspace.
async fn expect_unsupported(look: impl AsyncFn(&WorkspaceLookRequest) -> WorkspaceLook) {
    let bed = Bed::new();
    let first = look(&request(&bed, &["a.txt", "nothing", "../outside/secret.txt"])).await;
    assert!(matches!(first, WorkspaceLook::Unsupported { .. }), "{first:?}");
    let nowhere = WorkspaceLookRequest {
        root: bed.p("nowhere"),
        ..request(&bed, &["a.txt"])
    };
    assert_eq!(look(&nowhere).await, first);
}

#[test]
fn a_host_that_is_not_linux_lists_none() {
    for platform in ["darwin", "win32"] {
        local(expect_unsupported(async |what| {
            look_at_workspace_files(what, Some(platform)).await.unwrap()
        }));
    }
}

#[test]
fn an_ssh_host_without_the_helper_lists_none() {
    local(async {
        let files = ssh_host(SshHostOptions {
            owned_helper: false,
            open_sftp_channel: Some(Rc::new(|| {
                ChildProcess::spawn("sh", &["-c", "exit 1"], &SpawnOptions::default())
            })),
            ..SshHostOptions::default()
        })
        .fs();
        expect_unsupported(async |what| reads(&files).look(what).await.unwrap()).await;
    });
}
