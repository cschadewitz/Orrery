//! Where there is a lookup that shows the file opened to be in the workspace: Linux.

use std::fs;
use std::os::unix::fs::symlink;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use orrery_contracts::agents::model::LocalHost as LocalSpec;
use orrery_contracts::agents::{AgentHost as _, WorkspaceCopy, WorkspaceCopyRequest, WorkspaceReads, WorkspaceRefusal};
use orrery_hosts::LocalHost;
use orrery_hosts::workspace_read::{SeamCall, WorkspaceReadSeam, copy_workspace_file};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use super::{Files, helper, reads};
use crate::workspace_contained::*;

pub fn this_machine() -> Files {
    LocalHost::new(LocalSpec::new("local".to_owned())).fs()
}

/// Every case over every way there is on this system.
macro_rules! contained {
    ($($case:ident)*) => {
                mod on_this_machine {
            use super::*;
            $(#[test] fn $case() { local(async { crate::workspace_contained::$case(reads(&this_machine())).await }) })*
        }
                mod over_the_helper_of_an_ssh_host {
            use super::*;
            $(#[test] fn $case() { local(async { crate::workspace_contained::$case(reads(&helper(""))).await }) })*
        }
    };
}
contained! {
    gives_a_files_exact_bytes
    refuses_what_is_outside
    refuses_what_is_no_ordinary_file_without_waiting_on_one
    refuses_the_locations_it_is_told_to
    answers_gone
    says_changed
    does_not_copy_a_file_over_the_limit
    passes_on_what_its_caller_could_not_do_with_a_piece
}

/// `from` moves aside and becomes a link to `to`.
fn swap(from: &str, to: &str) {
    fs::rename(from, format!("{from}.was")).unwrap();
    symlink(to, from).unwrap();
}

/// The same in the helper, before its one open that names something in the open folder: the lookup.
fn swapping_helper(from: &str, to: &str) -> Files {
    helper(&format!(
        r#"
import os
real_open = os.open
def swapping_open(path, flags, *rest, **more):
    if os.open is swapping_open and isinstance(path, bytes) and path.count(b"/") > 4:
        os.open = real_open
        os.rename({from:?}, {from:?} + ".was")
        os.symlink({to:?}, {from:?})
    return real_open(path, flags, *rest, **more)
os.open = swapping_open
os.supports_dir_fd.add(swapping_open)"#
    ))
}

fn seam_call(act: impl Fn() + Send + Sync + 'static) -> Option<SeamCall> {
    Some(Arc::new(act))
}

async fn seamed(what: &WorkspaceCopyRequest, seam: WorkspaceReadSeam) -> (WorkspaceCopy, String) {
    let kept = Kept::default();
    let result = copy_workspace_file(what, &kept, &seam).await.unwrap();
    (result, String::from_utf8(kept.bytes.take()).unwrap())
}

#[test]
fn refuses_a_file_or_a_folder_swapped_for_a_link_out_while_it_is_opened() {
    for (path, from, to) in [
        ("a.txt", "ws/a.txt", "outside/secret.txt"),
        ("src/b.txt", "ws/src", "outside"),
    ] {
        let refused = (
            WorkspaceCopy::Refused {
                reason: WorkspaceRefusal::Outside,
            },
            String::new(),
        );
        local(async {
            let bed = Bed::new();
            bed.write("outside/b.txt", "SECRET");
            let (from, to) = (bed.p(from), bed.p(to));
            let seam = WorkspaceReadSeam {
                before_lookup: seam_call(move || swap(&from, &to)),
                ..WorkspaceReadSeam::default()
            };
            assert_eq!(seamed(&bed.request(path), seam).await, refused, "{path}");
        });
        local(async {
            let bed = Bed::new();
            bed.write("outside/b.txt", "SECRET");
            let files = swapping_helper(&bed.p(from), &bed.p(to));
            assert_eq!(copied(reads(&files), &bed.request(path)).await, refused, "{path}");
            assert!(
                fs::symlink_metadata(bed.p(from)).unwrap().is_symlink(),
                "it was swapped"
            );
        });
    }
}

/// This machine, and an SSH host's helper.
pub fn on_every_way(case: impl AsyncFn(&dyn WorkspaceReads)) {
    for way in [this_machine as fn() -> Files, || helper("")] {
        local(async { case(reads(&way())).await });
    }
}

#[test]
fn refuses_a_hard_link_to_a_protected_file_and_to_a_file_in_a_protected_folder() {
    on_every_way(async |reads| {
        let bed = Bed::new();
        bed.0.write("store/runs/deep/log", "SECRET");
        bed.write("config.yaml", "SECRET");
        for (from, to) in [
            ("store/runs/deep/log", "ws/harmless.txt"),
            ("config.yaml", "ws/notes.txt"),
            ("ws/a.txt", "ws/twin.txt"),
        ] {
            fs::hard_link(bed.p(from), bed.p(to)).unwrap();
        }
        let refuse = ["store", "config.yaml"];
        for path in ["harmless.txt", "notes.txt"] {
            expect_refused(reads, &bed.refusing(path, &refuse), WorkspaceRefusal::Protected).await;
        }
        // Two names in the workspace itself are no reason.
        assert_eq!(copied(reads, &bed.refusing("twin.txt", &refuse)).await.1, "inside");
    });
}

fn version(copy: WorkspaceCopy) -> String {
    match copy {
        WorkspaceCopy::Copied { version, .. } => version,
        other => panic!("{other:?}"),
    }
}

#[test]
fn copies_nothing_again_while_the_file_is_the_version_it_gave() {
    on_every_way(async |reads| {
        let bed = Bed::new();
        let known = version(copied(reads, &bed.request("a.txt")).await.0);
        let numbers: Vec<&str> = known.split(':').collect();
        assert!(numbers.len() == 5 && numbers[2] == "6", "{known}");
        assert!(numbers.iter().all(|n| n.parse::<u64>().is_ok()), "{known}");
        let still = |what: WorkspaceCopyRequest, known: &str| WorkspaceCopyRequest {
            known: Some(known.to_owned()),
            ..what
        };
        let unchanged = WorkspaceCopy::Unchanged {
            path: "a.txt".to_owned(),
        };
        let again = copied(reads, &still(bed.request("a.txt"), &known)).await;
        assert_eq!(again, (unchanged, String::new()));
        // Still asked whether it may be read at all.
        let refused = still(bed.refusing("a.txt", &["ws/a.txt"]), &known);
        expect_refused(reads, &refused, WorkspaceRefusal::Protected).await;

        // A change that keeps size and time.
        let then = UNIX_EPOCH + Duration::from_secs(1_767_225_600);
        let dated = || {
            let file = fs::OpenOptions::new().write(true).open(bed.p("ws/a.txt")).unwrap();
            file.set_times(fs::FileTimes::new().set_accessed(then).set_modified(then))
                .unwrap();
        };
        dated();
        let known = version(copied(reads, &bed.request("a.txt")).await.0);
        bed.write("ws/a.txt", "INSIDE");
        dated();
        let (result, text) = copied(reads, &still(bed.request("a.txt"), &known)).await;
        assert_ne!(version(result), known);
        assert_eq!(text, "INSIDE");
    });
}

/// A FIFO's writer there is not let through.
#[test]
fn never_opens_what_a_link_leads_to_outside() {
    on_every_way(async |reads| {
        let bed = Bed::new();
        let fifo = bed.p("outside/fifo");
        assert!(Command::new("mkfifo").arg(&fifo).status().unwrap().success());
        bed.link(&fifo, "ws/pipe");
        let mut writer = Command::new("sh")
            .args(["-c", &format!("echo woken > {fifo}")])
            .spawn()
            .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        for _ in 0..20 {
            expect_refused(reads, &bed.request("pipe"), WorkspaceRefusal::Outside).await;
        }
        assert!(writer.try_wait().unwrap().is_none());
        // It was waiting for a reader all along.
        assert_eq!(fs::read_to_string(&fifo).unwrap(), "woken\n");
        writer.wait().unwrap();
    });
}

/// The name the kernel gives is then the one the file has now.
#[test]
fn gives_the_file_it_found_when_the_name_is_pointed_elsewhere_after_the_lookup() {
    local(async {
        let bed = Bed::new();
        let (from, to) = (bed.p("ws/a.txt"), bed.p("outside/secret.txt"));
        let seam = WorkspaceReadSeam {
            found: seam_call(move || swap(&from, &to)),
            ..WorkspaceReadSeam::default()
        };
        let (result, text) = seamed(&bed.request("a.txt"), seam).await;
        let WorkspaceCopy::Copied { path, .. } = result else {
            panic!("{result:?}")
        };
        assert_eq!((path.as_str(), text.as_str()), ("a.txt.was", "inside"));
    });
}

#[test]
fn refuses_a_file_removed_or_moved_out_between_the_lookup_and_the_check() {
    let after = |act: fn(&str, &str)| {
        local(async {
            let bed = Bed::new();
            let (file, moved) = (bed.p("ws/a.txt"), bed.p("outside/moved"));
            let seam = WorkspaceReadSeam {
                found: seam_call(move || act(&file, &moved)),
                ..WorkspaceReadSeam::default()
            };
            seamed(&bed.request("a.txt"), seam).await
        })
    };
    let refused = |reason| (WorkspaceCopy::Refused { reason }, String::new());
    let removed = after(|file, _| fs::remove_file(file).unwrap());
    assert_eq!(removed, refused(WorkspaceRefusal::Swapped));
    let moved = after(|file, to| fs::rename(file, to).unwrap());
    assert_eq!(moved, refused(WorkspaceRefusal::Outside));
}

#[test]
fn refuses_a_file_with_a_second_name_when_it_cannot_look_through_the_whole_protected_folder() {
    local(async {
        let bed = Bed::new();
        for i in 0..5 {
            bed.0.write(&format!("store/{i}"), "");
        }
        fs::hard_link(bed.p("ws/a.txt"), bed.p("ws/twin.txt")).unwrap();
        let look = async |scan_limit: usize, path: &str| {
            let seam = WorkspaceReadSeam {
                scan_limit: Some(scan_limit),
                ..WorkspaceReadSeam::default()
            };
            seamed(&bed.refusing(path, &["store"]), seam).await.0
        };
        let reason = WorkspaceRefusal::Protected;
        assert_eq!(look(4, "a.txt").await, WorkspaceCopy::Refused { reason });
        for (limit, path) in [(5, "a.txt"), (4, "src/b.txt")] {
            let result = look(limit, path).await;
            assert!(matches!(result, WorkspaceCopy::Copied { .. }), "{path}: {result:?}");
        }
    });
}

/// A name that is not UTF-8 is a file like any other: found through a link, and judged by its bytes.
#[test]
fn judges_a_name_that_is_no_text_by_its_bytes() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;
    on_every_way(async |reads| {
        let bed = Bed::new();
        let name = OsStr::from_bytes(b"\xff\xfe.txt");
        fs::write(bed.0.join("ws").join(name), "odd").unwrap();
        fs::write(bed.0.join("outside").join(name), "SECRET").unwrap();
        symlink(name, bed.p("ws/to-odd")).unwrap();
        symlink(bed.0.join("outside").join(name), bed.p("ws/out-odd")).unwrap();
        let (result, text) = copied(reads, &bed.request("to-odd")).await;
        let WorkspaceCopy::Copied { path, .. } = result else {
            panic!("{result:?}")
        };
        assert_eq!((path.as_str(), text.as_str()), ("\u{fffd}\u{fffd}.txt", "odd"));
        expect_refused(reads, &bed.request("out-odd"), WorkspaceRefusal::Outside).await;
    });
}
