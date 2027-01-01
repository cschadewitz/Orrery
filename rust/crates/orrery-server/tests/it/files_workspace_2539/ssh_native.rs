//! `files.list` (#2544) and the `knownHash` of `files.stat` (#2545) for a run on an SSH host, over a
//! real sshd: each file is found and read, and git is asked, through `ssh` itself. The rules are the
//! other tests' (`files_list_2544`, `current.rs`); this shows that they hold over the transport. Skipped
//! where there is no sshd, unless `ORRERY_REQUIRE_SSHD=1`. From
//! packages/daemon/test/files-ssh-native-2544.test.ts, whose other case is in
//! crates/orrery-daemon/tests/capabilities/workspace_read_ssh.rs.

use std::os::unix::fs::symlink;
use std::process::Command;

use orrery_core::util::hash::sha256_bytes;
use orrery_protocol::FILES_LIST_RESULT_SCHEMA;
use pretty_assertions::assert_eq;

use super::contained::PIECE;
use super::current::{asked, hash, unchanged};
use super::*;
use crate::sshd::LoopbackSshd;

fn git(cwd: &Path, args: &[&str]) {
    let who = ["-c", "user.name=Test", "-c", "user.email=test@example.com"];
    let ran = Command::new("git").args(who).args(args).current_dir(cwd).output();
    let ran = ran.unwrap();
    assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
}

#[test]
fn lists_a_runs_files_tells_whether_one_changed_without_copying_it_and_sends_the_new_one() {
    let Some(sshd) = LoopbackSshd::serving(true) else {
        return;
    };
    run(async {
        let folder = Folder::new();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["add", "-A"],
            &["commit", "-qm", "one"],
        ] {
            git(&folder.at("ws"), args);
        }
        let mut spec = sshd.spec();
        spec.id = "local".to_owned();
        let host = Rc::new(SshHost::new(spec, SshHostOptions::default()));
        let asked = asked(host.clone());
        let f = folder.start(reading_with(Some(asked.clone()))).await;
        let (alice, bob) = (&f.h.tokens.alice, &f.h.tokens.bob);

        let plot = vec![b'a'; PIECE + 5];
        fs::create_dir(folder.at("ws/out")).unwrap();
        folder.write("ws/out/plot.bin", &plot);
        symlink(folder.at("outside/there.txt"), folder.at("ws/link-out")).unwrap();
        let locations = ["out/plot.bin", "link-out", "nothing"].map(|path| folder.named(&format!("ws/{path}")));
        for update in [
            json!({ "kind": "tool_call", "toolKind": "edit", "status": "pending", "locations": locations }),
            json!({ "kind": "tool_call_update", "status": "completed" }),
        ] {
            let mut update = update;
            update["toolCallId"] = json!("call");
            let payload = json!({ "stepRunId": "step", "sessionId": "s", "update": update });
            f.h.append("agent.update", &f.h.runs.alice, payload).await;
        }

        let of_alice = json!({ "runId": f.h.runs.alice });
        let listed = f.h.rpc(alice, "files.list", of_alice.clone()).await;
        assert_eq!(listed.get("error"), None, "{listed}");
        let listed = FILES_LIST_RESULT_SCHEMA.parse(&listed["result"]).unwrap();
        let entries = listed["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1, "{listed}");
        let expected = json!({ "source": "written", "dir": "out", "name": "plot.bin", "size": plot.len() });
        assert_includes(&entries[0], expected);
        // Only a run on the daemon's own host has a recorded start (`workspace.isolateRoots`); git is asked
        // in the other case.
        let incomplete = listed["incomplete"].as_str().unwrap();
        assert!(incomplete.contains("No commit was recorded"), "{incomplete}");
        assert_eq!(asked.pieces.get(), 0);
        // Another's run is not listed.
        assert_eq!(f.h.rpc(bob, "files.list", of_alice).await.get("result"), None);

        assert_eq!(entries[0]["ref"], f.at("out/plot.bin"));
        let first = f.alices("out/plot.bin").await;
        let expected = json!({ "size": plot.len(), "contentHash": sha256_bytes(&plot) });
        assert_includes(&first, expected);
        let copied = asked.pieces.get();
        assert!(copied > 0);
        assert_eq!(f.ask("out/plot.bin", hash(&first)).await, unchanged(hash(&first)));
        assert_eq!(asked.pieces.get(), copied);

        let next = vec![b'b'; plot.len()];
        folder.write("ws/out/plot.bin", &next);
        let second = f.another("out/plot.bin", hash(&first)).await;
        assert_eq!(hash(&second), sha256_bytes(&next));
        assert!(asked.pieces.get() > copied);
        assert!(f.download(&second).await == next);

        assert_eq!(code(&f.alice("link-out").await), "FILE_NOT_FOUND");
        f.h.close().await;
        host.close();
    });
}
