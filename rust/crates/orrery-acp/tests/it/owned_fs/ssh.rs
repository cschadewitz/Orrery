//! An `fs/*` request on an SSH host is checked on that host (#1032). The agent runs here and its file
//! I/O goes to an SSH host that is this machine: SFTP alone, or with the host's `python3` helper too.

use std::rc::Rc;

use orrery_base::{ChildProcess, SpawnOptions};
use orrery_contracts::agents::model::SshHost as SshSpec;
use orrery_contracts::agents::{AgentHost, FsIoMode};
use orrery_hosts::ssh_host::OpenChannel;
use orrery_hosts::ssh_owned_helper_script::OWNED_FS_HELPER_BOOTSTRAP;
use orrery_hosts::{SshHost, SshHostOptions};
use orrery_testkit::{TempWorkspace, local};
use serde_json::{Value, json};

use super::setup::{Probe, Records, SOURCE, Turn, absent, at, link, read, refused, root, workspace, write};
use super::{CHANGED, rule};

// The SFTP server the SSH host's own tests run against.
#[path = "../../../../orrery-hosts/src/fake_sftp_server.rs"]
mod fake_sftp_server;

/// What there is of the `python3` helper on the host.
enum Helper {
    /// It is never started.
    Off,
    /// The host has no `python3`.
    Absent,
    Runs,
}

struct Remote(SshHost);

impl Remote {
    fn new(helper: Helper) -> Self {
        let (program, args): (_, &'static [&'static str]) = match helper {
            Helper::Off | Helper::Absent => ("sh", &["-c", "exit 127"]),
            Helper::Runs => ("python3", &["-I", "-u", "-c", OWNED_FS_HELPER_BOOTSTRAP]),
        };
        let open_owned_helper: OpenChannel =
            Rc::new(move || ChildProcess::spawn(program, args, &SpawnOptions::default()));
        let mut spec = SshSpec::new("remote".to_owned(), "invalid".to_owned());
        spec.ssh_binary = "orrery-no-such-ssh-binary".to_owned();
        Remote(SshHost::new(
            spec,
            SshHostOptions {
                open_sftp_channel: Some(Rc::new(|| Ok(fake_sftp_server::start(Default::default())))),
                owned_helper: !matches!(helper, Helper::Off),
                open_owned_helper: Some(open_owned_helper),
                ..SshHostOptions::default()
            },
        ))
    }

    /// One turn in `dir`, on this host. Everything else is as `probe` says.
    async fn turn(&self, mut probe: Probe, dir: &TempWorkspace, ops: impl IntoIterator<Item = Value>) -> Turn {
        probe.spec = self.0.spec().clone();
        probe.fs = self.0.fs();
        probe.turn(&root(dir), ops).await
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.0.close();
    }
}

fn recorded(records: &Records) -> Probe {
    let mut probe = Probe::allowed();
    probe.record = records.keep();
    probe
}

#[test]
fn refuses_a_link_inside_the_roots_that_leads_outside_them_existing_target_or_not() {
    local(async {
        let (dir, outside) = (workspace(), TempWorkspace::new());
        outside.write("victim.txt", "safe");
        link(&at(&outside, "victim.txt"), &at(&dir, "src/link.txt"));
        link(&at(&outside, "created.txt"), &at(&dir, "src/dangling.txt"));
        let records = Records::default();
        let ops = [
            write(&at(&dir, "src/link.txt"), "pwned"),
            write(&at(&dir, "src/dangling.txt"), "pwned"),
            read(&at(&dir, "src/link.txt")),
        ];
        let turn = Remote::new(Helper::Off).turn(recorded(&records), &dir, ops).await;
        for outcome in &turn.outcomes {
            assert_eq!(refused(outcome), "outside session roots once links are followed");
        }
        assert_eq!(records.phases(), [""; 0]);
        assert_eq!(outside.read("victim.txt"), "safe");
        absent(&at(&outside, "created.txt"));
    });
}

#[test]
fn holds_a_link_inside_the_roots_to_the_rules_for_the_file_it_reaches() {
    local(async {
        let dir = workspace();
        let alias = at(&dir, "alias.ts");
        link(&at(&dir, "src/a.ts"), &alias);
        let rules = [rule("edit", "alias.ts", "allow"), rule("edit", "src/a.ts", "deny")];
        let probe = Probe::new(json!({ "default": "allow", "rules": rules }));
        let turn = Remote::new(Helper::Off).turn(probe, &dir, [write(&alias, "x")]).await;
        assert_eq!(refused(&turn.outcomes[0]), "not allowed: deny");
        assert_eq!(dir.read("src/a.ts"), SOURCE);
    });
}

#[test]
fn reads_and_writes_ordinary_files_new_ones_with_their_directories_recorded_as_unbound() {
    local(async {
        let dir = workspace();
        let records = Records::default();
        let ops = [
            read(&at(&dir, "src/a.ts")),
            write(&at(&dir, "src/a.ts"), "changed"),
            write(&at(&dir, "src/deep/new.ts"), "new"),
        ];
        let turn = Remote::new(Helper::Off).turn(recorded(&records), &dir, ops).await;
        assert_eq!(turn.outcomes[0], Ok(json!({ "content": SOURCE })));
        assert_eq!(dir.read("src/a.ts"), "changed");
        assert_eq!(dir.read("src/deep/new.ts"), "new");
        assert_eq!(records.io(), [FsIoMode::Unbound; 3]);
    });
}

#[test]
fn binds_the_io_through_the_hosts_python3_helper_where_it_runs_recorded_as_bound() {
    local(async {
        // A new file whose directories must be made first is still written by the helper, but recorded
        // unbound: the directories it makes are not shown to stay inside the roots.
        let (dir, outside) = (workspace(), TempWorkspace::new());
        outside.write("victim.txt", "safe");
        link(&at(&outside, "victim.txt"), &at(&dir, "src/link.txt"));
        let records = Records::default();
        let ops = [
            read(&at(&dir, "src/a.ts")),
            write(&at(&dir, "src/a.ts"), "changed"),
            write(&at(&dir, "src/deep/er/new.ts"), "new"),
            write(&at(&dir, "src/link.txt"), "pwned"),
            read(&at(&dir, "src/missing.ts")),
            write(&at(&dir, "src/sibling.ts"), "sibling"),
        ];
        let turn = Remote::new(Helper::Runs).turn(recorded(&records), &dir, ops).await;
        assert_eq!(turn.outcomes[0], Ok(json!({ "content": SOURCE })));
        assert_eq!(dir.read("src/a.ts"), "changed");
        assert_eq!(dir.read("src/deep/er/new.ts"), "new");
        assert_eq!(
            refused(&turn.outcomes[3]),
            "outside session roots once links are followed"
        );
        let missing = turn.outcomes[4].as_ref().unwrap_err();
        assert!(missing["data"].is_object(), "{missing}");
        assert_eq!(outside.read("victim.txt"), "safe");
        assert_eq!(dir.read("src/sibling.ts"), "sibling");
        let recorded: Vec<_> = records.authorized().into_iter().map(|of| (of.display, of.io)).collect();
        let expected = [
            ("src/a.ts", FsIoMode::Bound),
            ("src/a.ts", FsIoMode::Bound),
            ("src/deep/er/new.ts", FsIoMode::Unbound),
            ("src/missing.ts", FsIoMode::Bound),
            ("src/sibling.ts", FsIoMode::Bound),
        ];
        assert_eq!(recorded, expected.map(|(display, io)| (display.to_owned(), io)));
    });
}

#[test]
fn writes_only_the_very_file_authorized_through_the_helper_one_put_in_its_place_is_left_alone() {
    local(async {
        let dir = workspace();
        dir.write("src/swapped.ts", "other\n");
        let [target, moved, swapped] = ["a", "moved", "swapped"].map(|name| at(&dir, &format!("src/{name}.ts")));
        let records = Records::default();
        let mut probe = Probe::allowed();
        let ops = [write(&target, "new")];
        probe.record = records.recorder(move || {
            std::fs::rename(&target, &moved).unwrap();
            std::fs::rename(&swapped, &target).unwrap();
            Ok(())
        });
        let turn = Remote::new(Helper::Runs).turn(probe, &dir, ops).await;
        assert_eq!(refused(&turn.outcomes[0]), CHANGED);
        assert_eq!(records.phases(), ["authorized", "not-dispatched"]);
        assert_eq!(dir.read("src/a.ts"), "other\n");
        assert_eq!(dir.read("src/moved.ts"), SOURCE);
    });
}

#[test]
fn falls_back_to_the_sftp_path_checks_on_a_host_without_python3_recorded_as_unbound() {
    local(async {
        let dir = workspace();
        let records = Records::default();
        let ops = [read(&at(&dir, "src/a.ts")), write(&at(&dir, "src/deep/new.ts"), "new")];
        let turn = Remote::new(Helper::Absent).turn(recorded(&records), &dir, ops).await;
        assert_eq!(turn.outcomes[0], Ok(json!({ "content": SOURCE })));
        assert_eq!(dir.read("src/deep/new.ts"), "new");
        assert_eq!(records.io(), [FsIoMode::Unbound; 2]);
    });
}
