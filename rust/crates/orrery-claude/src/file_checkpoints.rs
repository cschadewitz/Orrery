//! What Orrery sees of the files Claude's edit tools change, on a Claude Agent SDK session that
//! keeps Claude Code's file checkpoints (#1139).
//!
//! Claude Code can wind a session's files back to a message, but it says only which files it
//! would put back, not whether they still hold what its edits left. So Orrery reads each file
//! itself: before an edit call runs (`Before`, from a `PreToolUse` hook beside Orrery's deciding
//! one, which Claude Code calls together; a call that is then refused leaves the file as the
//! digest says) and once it has run (`After`, from `PostToolUse` or `PostToolUseFailure`). Both
//! wait for the session's listeners, which record them, so the record exists before the edit
//! runs and before Claude sees its result. A restore then compares a file with the last digest
//! seen for it, and leaves alone any file somebody changed since.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{LocalBoxFuture, Subscription, json, node_path};
use orrery_contracts::agents::{FileEditListener, FileEditObservation, FileEditPhase};
use orrery_sys::{NodeError, crypto, fs};
use serde_json::Value;

use crate::adapter::{HookMatcher, Hooks};
use crate::js::text_of;

/// Claude Code's tools whose changes its file checkpoints hold, and the input naming the file.
const EDIT_TOOLS: [(&str, &str); 4] = [
    ("Edit", "file_path"),
    ("MultiEdit", "file_path"),
    ("Write", "file_path"),
    ("NotebookEdit", "notebook_path"),
];
const MATCHER: &str = "Edit|MultiEdit|Write|NotebookEdit";

/// A file's content as one string: `sha256:<hex>` of a regular file's bytes, `absent`, `other`
/// (a link, a directory or anything not a regular file: never followed) or `unreadable`.
pub async fn file_digest(path: &str) -> String {
    let read = async {
        if !fs::lstat(path).await?.is_file() {
            return Ok("other".to_owned());
        }
        let bytes = fs::read_file(path).await?;
        fs::blocking(move || Ok(format!("sha256:{}", crypto::sha256_hex(bytes)))).await
    };
    read.await
        .unwrap_or_else(|error: NodeError| if error.is("ENOENT") { "absent" } else { "unreadable" }.to_owned())
}

/// The file an edit tool call names, absolute against `cwd`; `None` for any other call.
pub fn edited_file(tool_name: &str, tool_input: Option<&Value>, cwd: &str) -> Option<String> {
    let (_, key) = EDIT_TOOLS.iter().find(|(name, _)| *name == tool_name)?;
    let value = text_of(tool_input?.get(key)).filter(|path| !path.is_empty())?;
    Some(if node_path::is_absolute(value) {
        value.to_owned()
    } else {
        node_path::resolve(&[cwd, value])
    })
}

#[derive(Default)]
struct Watching {
    listeners: RefCell<Vec<(u64, FileEditListener)>>,
    next: Cell<u64>,
}

/// The observing hooks, and where their observations go.
#[derive(Clone)]
pub struct FileEditObserver {
    cwd: Rc<str>,
    watching: Rc<Watching>,
}

impl FileEditObserver {
    pub fn new(cwd: &str) -> Self {
        FileEditObserver {
            cwd: cwd.into(),
            watching: Rc::default(),
        }
    }

    /// One observe-only callback before each edit and one after it.
    pub fn hooks(&self) -> Hooks {
        [
            ("PreToolUse", FileEditPhase::Before),
            ("PostToolUse", FileEditPhase::After),
            ("PostToolUseFailure", FileEditPhase::After),
        ]
        .into_iter()
        .map(|(event, phase)| {
            let observer = self.clone();
            let hook = HookMatcher {
                matcher: Some(MATCHER.to_owned()),
                ..HookMatcher::observing(Rc::new(move |input, tool_use_id, _signal| {
                    observer.clone().saw(phase, input, tool_use_id)
                }))
            };
            (event, vec![hook])
        })
        .collect()
    }

    fn saw(self, phase: FileEditPhase, input: Value, tool_use_id: Option<String>) -> LocalBoxFuture<'static, Value> {
        Box::pin(async move {
            let id = tool_use_id.or_else(|| text_of(input.get("tool_use_id")).map(str::to_owned));
            let path =
                text_of(input.get("tool_name")).and_then(|name| edited_file(name, input.get("tool_input"), &self.cwd));
            if let (Some(tool_use_id), Some(path)) = (id.filter(|id| !id.is_empty()), path) {
                let digest = file_digest(&path).await;
                self.tell(FileEditObservation {
                    tool_use_id,
                    phase,
                    path,
                    digest,
                })
                .await;
            }
            // Observe only: never a decision.
            json!({})
        })
    }

    async fn tell(&self, observation: FileEditObservation) {
        // Every listener is told at once, and each records what it saw before the edit goes on.
        let told: Vec<_> = self
            .watching
            .listeners
            .borrow()
            .iter()
            .map(|(_, listener)| listener.clone())
            .collect();
        let told: Vec<_> = told.iter().map(|listener| listener(observation.clone())).collect();
        for recorded in told {
            recorded.await;
        }
    }

    pub fn observe(&self, listener: FileEditListener) -> Subscription {
        let id = self.watching.next.replace(self.watching.next.get() + 1);
        self.watching.listeners.borrow_mut().push((id, listener));
        let watching = self.watching.clone();
        Subscription::new(move || {
            let removed = {
                let mut listeners = watching.listeners.borrow_mut();
                let at = listeners.iter().position(|(own, _)| *own == id);
                at.map(|at| listeners.remove(at))
            };
            drop(removed);
        })
    }
}
