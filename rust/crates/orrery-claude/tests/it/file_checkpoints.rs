//! Claude Code's file checkpoints (#1139): what Orrery sees of the files Claude's edit tools change, and a session
//! that winds them back to a message, but not what a shell command wrote. Without `file_checkpoints`, nothing is
//! asked of Claude Code and nothing is offered. From packages/agents/test/claude-sdk-file-checkpoints-1139.test.ts.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{AbortSignal, Promise, json};
use orrery_claude::file_checkpoints::*;
use orrery_contracts::agents::{FileEditObservation, FileEditPhase};
use orrery_sys::crypto::sha256_hex;
use pretty_assertions::assert_eq;
use serde_json::Value;

use crate::support::{TempDir, run};

#[cfg(unix)]
#[test]
fn finds_the_file_an_edit_names_as_the_typescript_does() {
    use orrery_js::json::parse;
    use orrery_vectors::Answer;

    orrery_vectors::load("claude/file-checkpoints.edited").check(|case| {
        let input = parse(&case.input).unwrap();
        let file = edited_file(input["tool"].as_str().unwrap(), input.get("input"), "/work");
        file.map_or_else(Answer::undefined, |file| Answer::json(&file))
    });
}

#[test]
fn reads_a_regular_file_and_follows_no_link() {
    run(async {
        let dir = TempDir::new();
        // Not text: the digest is of the bytes.
        let file = dir.join("edited.bin");
        let bytes = [0x6f, 0x00, 0xff, 0xfe, 0x0a, 0xc3, 0x28];
        std::fs::write(&file, bytes).unwrap();
        assert_eq!(file_digest(&file).await, format!("sha256:{}", sha256_hex(bytes)));
        assert_eq!(file_digest(&dir.join("absent")).await, "absent");
        assert_eq!(file_digest(dir.path()).await, "other");
        #[cfg(unix)]
        {
            let link = dir.join("link");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            assert_eq!(file_digest(&link).await, "other");
            // Under a file there is no directory to look in: not the same as absent.
            assert_eq!(file_digest(&format!("{file}/x")).await, "unreadable");
        }
    });
}

#[test]
fn tells_its_observers_each_edited_files_digest_and_waits_for_them() {
    run(async {
        let dir = TempDir::new();
        let file = dir.write("a.txt", "before");
        let observer = FileEditObserver::new(dir.path());
        let hooks = observer.hooks();
        assert_eq!(
            hooks.keys().copied().collect::<Vec<_>>(),
            ["PreToolUse", "PostToolUse", "PostToolUseFailure"]
        );
        let seen: Rc<RefCell<Vec<FileEditObservation>>> = Rc::default();
        let recorded = observer.observe(Rc::new({
            let seen = seen.clone();
            move |observation| {
                let seen = seen.clone();
                Promise::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    seen.borrow_mut().push(observation);
                })
            }
        }));
        let hook = async |event: &str, input: Value, id: Option<&str>| {
            let [matcher] = hooks[event].as_slice() else {
                panic!("one matcher")
            };
            assert_eq!(matcher.matcher.as_deref(), Some("Edit|MultiEdit|Write|NotebookEdit"));
            assert!(!matcher.blocks_on_failure);
            matcher.hooks[0](input, id.map(str::to_owned), AbortSignal::never()).await
        };
        let edit = json!({ "tool_name": "Edit", "tool_input": { "file_path": "a.txt" }, "tool_use_id": "own" });
        assert_eq!(hook("PreToolUse", edit.clone(), Some("t1")).await, json!({}));
        assert_eq!(seen.borrow().len(), 1, "the edit waits until it is recorded");
        std::fs::write(&file, "after").unwrap();
        hook("PostToolUse", edit.clone(), None).await;
        hook(
            "PostToolUseFailure",
            json!({ "tool_name": "Bash", "tool_input": { "command": "x" } }),
            Some("t2"),
        )
        .await;
        hook(
            "PreToolUse",
            json!({ "tool_name": "Edit", "tool_input": { "file_path": "a.txt" } }),
            None,
        )
        .await;
        let observation = |tool_use_id: &str, phase, text: &str| FileEditObservation {
            tool_use_id: tool_use_id.to_owned(),
            phase,
            path: file.clone(),
            digest: format!("sha256:{}", sha256_hex(text)),
        };
        assert_eq!(
            seen.take(),
            [
                observation("t1", FileEditPhase::Before, "before"),
                observation("own", FileEditPhase::After, "after"),
            ]
        );
        recorded.end();
        hook("PreToolUse", edit, Some("t3")).await;
        assert!(seen.borrow().is_empty());
    });
}

/// Sessions over the stand-in, which keeps copies the way Claude Code does when the SDK switches checkpointing on.
#[cfg(unix)]
mod sessions {
    use orrery_base::OrreryError;
    use orrery_claude::session::ClaudeSdkSessionOptions;
    use orrery_contracts::agents::{
        AgentSession, FileCheckpoints, FileRewindApplied, FileRewindPreview, PromptOptions,
    };
    use orrery_sys::crypto::random_uuid;
    use pretty_assertions::{assert_eq, assert_ne};

    use super::*;
    use crate::stand::{Heard, Stand, failure, stand};
    use crate::support::agent;

    const LOG: &str = "stand-in.log";
    const CHECKPOINTING: &str = "CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING";
    /// Not text: a rewind that went through a string would not give these bytes back.
    const ORIGINAL: [u8; 12] = [0x6f, 0x72, 0x63, 0x61, 0x00, 0xff, 0xfe, 0x0a, 0xc3, 0x28, 0x0d, 0x0a];

    /// A session that may do anything without asking.
    async fn open(s: &Stand, change: impl FnOnce(&mut ClaudeSdkSessionOptions)) -> Rc<dyn AgentSession> {
        s.open_with(&[("STAND_IN_LOG", &s.dir.join(LOG))], |o| {
            let permissions = json!({ "default": "allow", "rules": [] });
            o.agent = agent(json!({ "cancelGraceMs": 2_000, "permissions": permissions }));
            change(o);
        })
        .await
    }

    /// A session that keeps checkpoints, and what winds back to them.
    async fn checkpointed(s: &Stand) -> (Rc<dyn AgentSession>, Rc<dyn FileCheckpoints>) {
        let session = open(s, |o| o.file_checkpoints = true).await;
        let checkpoints = session.file_checkpoints().expect("file checkpoints");
        (session, checkpoints)
    }

    /// One turn whose message carries this id.
    async fn prompt(session: &Rc<dyn AgentSession>, text: &str, checkpoint: &str) {
        let options = PromptOptions {
            file_checkpoint: Some(checkpoint.to_owned()),
            ..PromptOptions::default()
        };
        session.prompt(text.into(), options).await.unwrap();
    }

    fn edit(path: &str, content: &str) -> String {
        format!("edit {}", json!({ "path": path, "content": content }))
    }

    fn shell(path: &str, content: &str) -> String {
        format!("shell {}", json!({ "path": path, "content": content }))
    }

    /// The environment Claude Code was started with.
    fn started_with(s: &Stand) -> Value {
        s.logged(LOG, "env").remove(0)
    }

    /// The id of the first message Claude Code read.
    fn first_message_id(s: &Stand) -> Option<Value> {
        let mut heard = s.logged(LOG, "in").into_iter();
        let message = heard.find(|heard| heard["type"] == "user");
        message.expect("a message").get("uuid").cloned()
    }

    #[test]
    fn winds_the_files_claudes_edit_tools_changed_back_byte_for_byte_and_leaves_a_shell_commands() {
        stand(async |s| {
            let read = |path: &str| std::fs::read_to_string(path).unwrap();
            let edited = s.dir.join("edited.bin");
            std::fs::write(&edited, ORIGINAL).unwrap();
            let created = s.dir.join("created.txt");
            let shelled = s.dir.write("shelled.txt", "before\n");
            let (session, checkpoints) = checkpointed(s).await;
            assert_eq!(checkpoints.session_id(), session.acp_session_id());

            let step = random_uuid();
            prompt(&session, &edit(&edited, "changed by Claude\n"), &step).await;
            prompt(&session, &edit(&created, "new file\n"), &random_uuid()).await;
            prompt(&session, &shell(&shelled, "changed by a command\n"), &random_uuid()).await;
            assert_eq!(read(&edited), "changed by Claude\n");

            // Asked which files it would put back; nothing changes.
            let would = FileRewindPreview {
                can_rewind: true,
                files: vec![edited.clone(), created.clone()],
                insertions: Some(2),
                deletions: Some(2),
                ..FileRewindPreview::default()
            };
            assert_eq!(checkpoints.preview(&step).await.unwrap(), would);
            assert_eq!(read(&edited), "changed by Claude\n");

            let done = FileRewindApplied {
                can_rewind: true,
                skipped_links: Some(0),
                ..FileRewindApplied::default()
            };
            assert_eq!(checkpoints.rewind(&step).await.unwrap(), done);
            assert_eq!(std::fs::read(&edited).unwrap(), ORIGINAL);
            let gone = std::fs::read(&created).unwrap_err();
            assert_eq!(gone.kind(), std::io::ErrorKind::NotFound);
            // A shell command's change is no checkpoint's: it stays.
            assert_eq!(read(&shelled), "changed by a command\n");

            assert_eq!(started_with(s)[CHECKPOINTING], "true");
            assert_eq!(first_message_id(s), Some(json!(step)));
            assert_eq!(
                s.logged(LOG, "rewind"),
                [
                    json!({ "subtype": "rewind_files", "user_message_id": step, "dry_run": true }),
                    json!({ "subtype": "rewind_files", "user_message_id": step }),
                ]
            );
        });
    }

    #[test]
    fn tells_its_observers_each_edited_files_digest_before_and_after_the_edit_and_nothing_of_a_command() {
        stand(async |s| {
            let edited = s.dir.join("edited.bin");
            std::fs::write(&edited, ORIGINAL).unwrap();
            let (session, checkpoints) = checkpointed(s).await;
            let seen: Rc<RefCell<Vec<FileEditObservation>>> = Rc::default();
            // What each file held while its observation was being recorded.
            let held: Rc<RefCell<Vec<String>>> = Rc::default();
            let observing = checkpoints.observe(Rc::new({
                let (seen, held) = (seen.clone(), held.clone());
                move |observation| {
                    let (seen, held) = (seen.clone(), held.clone());
                    Promise::spawn(async move {
                        let path = observation.path.clone();
                        seen.borrow_mut().push(observation);
                        let digest = file_digest(&path).await;
                        held.borrow_mut().push(digest);
                    })
                }
            }));
            let before = file_digest(&edited).await;
            prompt(&session, &edit(&edited, "changed by Claude\n"), &random_uuid()).await;
            prompt(&session, &shell(&s.dir.join("shelled.txt"), "x\n"), &random_uuid()).await;
            let after = file_digest(&edited).await;
            assert_eq!(before, format!("sha256:{}", sha256_hex(ORIGINAL)));
            assert_ne!(after, before);
            let tool_use_id = seen.borrow()[0].tool_use_id.clone();
            let observation = |phase, digest: &str| FileEditObservation {
                tool_use_id: tool_use_id.clone(),
                phase,
                path: edited.clone(),
                digest: digest.to_owned(),
            };
            assert_eq!(
                *seen.borrow(),
                [
                    observation(FileEditPhase::Before, &before),
                    observation(FileEditPhase::After, &after),
                ]
            );
            // Each was taken while the file held what it says: the edit waited for the first.
            assert_eq!(*held.borrow(), [before, after]);

            observing.end();
            prompt(&session, &edit(&edited, "again\n"), &random_uuid()).await;
            assert_eq!(seen.borrow().len(), 2);
        });
    }

    #[test]
    fn a_file_the_edit_creates_is_seen_absent_first() {
        stand(async |s| {
            let created = s.dir.join("created.txt");
            let (session, checkpoints) = checkpointed(s).await;
            let seen: Rc<RefCell<Vec<(FileEditPhase, String)>>> = Rc::default();
            let into = seen.clone();
            let _observing = checkpoints.observe(Rc::new(move |observation| {
                into.borrow_mut().push((observation.phase, observation.digest));
                Promise::resolved(())
            }));
            prompt(&session, &edit(&created, "new\n"), &random_uuid()).await;
            let after = file_digest(&created).await;
            assert_eq!(
                *seen.borrow(),
                [
                    (FileEditPhase::Before, "absent".to_owned()),
                    (FileEditPhase::After, after),
                ]
            );
        });
    }

    #[test]
    fn says_when_claude_code_has_no_checkpoint_for_the_message() {
        stand(async |s| {
            let (session, checkpoints) = checkpointed(s).await;
            prompt(&session, "hello", &random_uuid()).await;
            let unknown = random_uuid();
            let error = Some("No file checkpoint found for this message.".to_owned());
            let preview = FileRewindPreview {
                error: error.clone(),
                ..FileRewindPreview::default()
            };
            assert_eq!(checkpoints.preview(&unknown).await.unwrap(), preview);
            let applied = FileRewindApplied {
                error,
                ..FileRewindApplied::default()
            };
            assert_eq!(checkpoints.rewind(&unknown).await.unwrap(), applied);
        });
    }

    #[track_caller]
    fn says(error: &OrreryError, what: &str) {
        assert!(error.message().contains(what), "{error:?}");
    }

    #[test]
    fn refuses_a_checkpoint_that_is_not_a_message_id_and_a_rewind_during_a_turn() {
        stand(async |s| {
            let (session, checkpoints) = checkpointed(s).await;
            let not_an_id = "a file checkpoint is a message UUID";
            says(&failure(checkpoints.preview("../etc").await), not_an_id);
            says(&failure(checkpoints.rewind("../etc").await), not_an_id);
            let heard = Heard::of(&session);
            let running = Promise::spawn({
                let session = session.clone();
                async move { prompt(&session, "slow", &random_uuid()).await }
            });
            heard.said("working", 1).await;
            says(&failure(checkpoints.rewind(&random_uuid()).await), "a turn is running");
            session.cancel().await.unwrap();
            running.await;
        });
    }

    #[test]
    fn without_file_checkpoints_keeps_no_copies_offers_no_rewind_and_sends_no_caller_id() {
        stand(async |s| {
            let session = open(s, |_| {}).await;
            assert!(session.file_checkpoints().is_none());
            prompt(&session, "hello", &random_uuid()).await;
            assert_eq!(started_with(s).get(CHECKPOINTING), None);
            assert_eq!(first_message_id(s), None);
        });
    }

    #[test]
    fn takes_a_secret_value_out_of_the_files_a_preview_names() {
        const SECRET: &str = "orrery-secret-1139";
        stand(async |s| {
            let edited = s.dir.write(&format!("{SECRET}.txt"), "a\n");
            let session = open(s, |o| {
                o.file_checkpoints = true;
                o.secret_values = vec![SECRET.into()];
            })
            .await;
            let checkpoints = session.file_checkpoints().unwrap();
            let step = random_uuid();
            prompt(&session, &edit(&edited, "b\n"), &step).await;
            let files = checkpoints.preview(&step).await.unwrap().files;
            assert!(matches!(&files[..], [file] if !file.contains(SECRET)), "{files:?}");
            checkpoints.rewind(&step).await.unwrap();
            assert_eq!(std::fs::read_to_string(&edited).unwrap(), "a\n");
        });
    }
}
