//! What Orrery sees of the files Claude's edit tools change (#1139), without a session. From
//! packages/agents/test/claude-sdk-file-checkpoints-1139.test.ts.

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
