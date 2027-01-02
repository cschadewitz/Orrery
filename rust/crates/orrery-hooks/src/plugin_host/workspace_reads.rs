//! The files of a run's workspace (#2539) on a host that a plugin made or changed. The plugin host reads them, and
//! gives each piece in a call of its own, which is answered when the piece has been dealt with.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_contracts::agents::host::{
    ChangesGap, WorkspaceChanges, WorkspaceChangesRequest, WorkspaceCopy, WorkspaceCopyRequest, WorkspaceEntry,
    WorkspaceLook, WorkspaceLookRequest, WorkspacePieces, WorkspaceReads, WorkspaceRefusal, WorkspaceWithheld,
};
use orrery_js::buffer::from_base64;
use serde::Deserialize;
use tokio::sync::{mpsc, oneshot};

use super::agent_host::{Remote, misshapen};
use super::client::PluginHost;

/// A piece of a file, and who waits until it has been dealt with.
struct Piece {
    bytes: Vec<u8>,
    dealt_with: oneshot::Sender<Result<()>>,
}

/// Where the pieces of each copy that is under way go, by the number the daemon gave it.
#[derive(Default)]
pub(super) struct Copies {
    last: Cell<u64>,
    under_way: RefCell<HashMap<u64, mpsc::UnboundedSender<Piece>>>,
}

thread_local! {
    /// One table for all hosts, as for the exits of their processes.
    static COPIES: Rc<Copies> = Rc::default();
}

impl Copies {
    /// The copies of all hosts, and from now on the pieces that `host` gives of them.
    pub fn of(host: &PluginHost) -> Rc<Copies> {
        let copies = COPIES.with(Rc::clone);
        let given = copies.clone();
        host.on_call(
            "host.fs.workspace.piece",
            Rc::new(move |call| {
                let dealt_with = given.give(&call.params);
                Box::pin(async move {
                    // Dropped without a word: the copy it belongs to is over.
                    dealt_with?.await.unwrap_or_else(|_| Err(over())).map(|()| None)
                })
            }),
        );
        copies
    }

    fn give(&self, params: &Json) -> Result<oneshot::Receiver<Result<()>>> {
        let copy = params.get("copy").and_then(Json::as_u64);
        let bytes = params.get("bytes").and_then(Json::as_str).map(from_base64);
        let (Some(copy), Some(bytes)) = (copy, bytes) else {
            return Err(misshapen("host.fs.workspace.copy"));
        };
        let (dealt_with, answer) = oneshot::channel();
        let under_way = self.under_way.borrow();
        let copy = under_way.get(&copy).ok_or_else(over)?;
        copy.send(Piece { bytes, dealt_with }).map_err(|_| over())?;
        Ok(answer)
    }

    fn begin(self: &Rc<Self>) -> UnderWay {
        let number = self.last.get() + 1;
        self.last.set(number);
        let (to, pieces) = mpsc::unbounded_channel();
        self.under_way.borrow_mut().insert(number, to);
        let copies = self.clone();
        UnderWay { copies, number, pieces }
    }
}

/// One copy, until it is dropped.
struct UnderWay {
    copies: Rc<Copies>,
    number: u64,
    pieces: mpsc::UnboundedReceiver<Piece>,
}

impl Drop for UnderWay {
    fn drop(&mut self) {
        self.copies.under_way.borrow_mut().remove(&self.number);
    }
}

fn over() -> OrreryError {
    OrreryError::new(ErrorCode::Internal, "the copy of this file is over")
}

/// What became of a copy, as TypeScript has it.
#[derive(Deserialize)]
#[serde(tag = "outcome", rename_all = "camelCase")]
enum Outcome {
    Copied {
        size: u64,
        version: String,
        path: String,
        #[serde(default)]
        redacted: bool,
    },
    Unchanged {
        path: String,
    },
    Refused {
        reason: String,
    },
    TooLarge {
        size: u64,
    },
    Changed,
    Gone,
    Withheld {
        reason: Withheld,
        detail: String,
    },
    Unsupported {
        detail: String,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Withheld {
    Protected,
    TooLarge,
}

impl Outcome {
    fn read(self) -> Option<WorkspaceCopy> {
        Some(match self {
            Outcome::Copied {
                size,
                version,
                path,
                redacted,
            } => WorkspaceCopy::Copied {
                size,
                version,
                path,
                redacted,
            },
            Outcome::Unchanged { path } => WorkspaceCopy::Unchanged { path },
            Outcome::Refused { reason } => WorkspaceCopy::Refused {
                reason: WorkspaceRefusal::parse(&reason)?,
            },
            Outcome::TooLarge { size } => WorkspaceCopy::TooLarge { size },
            Outcome::Changed => WorkspaceCopy::Changed,
            Outcome::Gone => WorkspaceCopy::Gone,
            Outcome::Withheld { reason, detail } => WorkspaceCopy::Withheld {
                reason: match reason {
                    Withheld::Protected => WorkspaceWithheld::Protected,
                    Withheld::TooLarge => WorkspaceWithheld::TooLarge,
                },
                detail,
            },
            Outcome::Unsupported { detail } => WorkspaceCopy::Unsupported { detail },
        })
    }
}

fn copy_request(request: &WorkspaceCopyRequest) -> Json {
    let WorkspaceCopyRequest {
        root,
        root_may_be_link,
        path,
        refuse,
        max_bytes,
        known,
    } = request;
    let mut asked = json!({
        "root": root,
        "rootMayBeLink": root_may_be_link,
        "path": path,
        "refuse": refuse,
        "maxBytes": max_bytes,
    });
    if let Some(known) = known {
        asked["known"] = known.as_str().into();
    }
    asked
}

/// What a look at some paths found.
#[derive(Deserialize)]
#[serde(tag = "outcome", rename_all = "camelCase")]
enum Look {
    Looked { files: Vec<Option<Entry>> },
    Gone,
    Unsupported { detail: String },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    path: String,
    size: u64,
    /// Of any size, and `null` for what is no number.
    changed_at: Option<f64>,
}

impl From<Look> for WorkspaceLook {
    fn from(looked: Look) -> WorkspaceLook {
        let entry = |Entry { path, size, changed_at }| WorkspaceEntry {
            path,
            size,
            // A time that no date has stays one.
            changed_at: changed_at.map_or(i64::MAX, |at| at as i64),
        };
        match looked {
            Look::Looked { files } => WorkspaceLook::Looked {
                files: files.into_iter().map(|file| file.map(entry)).collect(),
            },
            Look::Gone => WorkspaceLook::Gone,
            Look::Unsupported { detail } => WorkspaceLook::Unsupported { detail },
        }
    }
}

#[derive(Deserialize)]
struct Named {
    names: Vec<Option<String>>,
    changes: Changes,
}

#[derive(Deserialize)]
#[serde(tag = "outcome", rename_all = "kebab-case")]
enum Changes {
    Listed { gaps: Vec<String> },
    Gone,
    NoGit,
    Failed { detail: String },
}

impl Changes {
    fn read(self) -> Option<WorkspaceChanges> {
        Some(match self {
            Changes::Listed { gaps } => WorkspaceChanges::Listed {
                gaps: gaps.iter().map(|gap| ChangesGap::parse(gap)).collect::<Option<_>>()?,
            },
            Changes::Gone => WorkspaceChanges::Gone,
            Changes::NoGit => WorkspaceChanges::NoGit,
            Changes::Failed { detail } => WorkspaceChanges::Failed { detail },
        })
    }
}

#[async_trait(?Send)]
impl WorkspaceReads for Remote {
    fn has_look(&self) -> bool {
        self.workspace.is_some_and(|workspace| workspace.look)
    }

    fn has_changes(&self) -> bool {
        self.workspace.is_some_and(|workspace| workspace.changes)
    }

    async fn look(&self, request: &WorkspaceLookRequest) -> Result<WorkspaceLook> {
        let WorkspaceLookRequest {
            root,
            root_may_be_link,
            paths,
            refuse,
        } = request;
        let request = json!({ "root": root, "rootMayBeLink": root_may_be_link, "paths": paths, "refuse": refuse });
        let looked: Look = self
            .ask("host.fs.workspace.look", json!({ "request": request }))
            .await?;
        Ok(looked.into())
    }

    async fn changes(
        &self,
        request: &WorkspaceChangesRequest,
        name: &dyn for<'n> Fn(Option<&'n str>),
    ) -> Result<WorkspaceChanges> {
        let method = "host.fs.workspace.changes";
        let WorkspaceChangesRequest {
            root,
            root_may_be_link,
            base,
            timeout_ms,
            max_bytes,
        } = request;
        let mut request = json!({ "root": root, "rootMayBeLink": root_may_be_link, "base": base });
        for (limit, value) in [("timeoutMs", timeout_ms), ("maxBytes", max_bytes)] {
            if let Some(value) = value {
                request[limit] = json!(value);
            }
        }
        let Named { names, changes } = self.ask(method, json!({ "request": request })).await?;
        let changes = changes.read().ok_or_else(|| misshapen(method))?;
        names.iter().for_each(|path| name(path.as_deref()));
        Ok(changes)
    }

    async fn copy(&self, request: &WorkspaceCopyRequest, pieces: &dyn WorkspacePieces) -> Result<WorkspaceCopy> {
        let method = "host.fs.workspace.copy";
        let mut copy = self.copies.begin();
        let params = json!({ "copy": copy.number, "request": copy_request(request) });
        let answer = self.ask::<Outcome>(method, params);
        tokio::pin!(answer);
        loop {
            tokio::select! {
                biased;
                Some(piece) = copy.pieces.recv() => {
                    // A plugin that no longer waits for it has given up on the copy, and says so itself.
                    let _ = piece.dealt_with.send(pieces.write(&piece.bytes).await);
                }
                copied = &mut answer => return copied?.read().ok_or_else(|| misshapen(method)),
            }
        }
    }
}
