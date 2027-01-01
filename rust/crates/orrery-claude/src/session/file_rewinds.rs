//! Claude Code's file checkpoints (#1139): winding files back to a message, and what its edits changed.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Result, Subscription, finish, json};
use orrery_contracts::agents::{FileCheckpoints, FileEditListener, FileRewindApplied, FileRewindPreview};
use orrery_js::string;
use serde_json::Value;

use super::checks::is_session_id;
use super::live::Live;
use crate::file_checkpoints::FileEditObserver;
use crate::js::{items_of, number_of, text_of};

pub(super) struct FileRewinds {
    pub(super) live: Rc<Live>,
    /// The transcript the checkpoints are kept in.
    pub(super) session_id: String,
    pub(super) edits: FileEditObserver,
}

/// Claude Code's reason a rewind could not run, bounded: its own fixed sentences ("No file checkpoint found
/// for this message.") name nothing from the workspace.
fn rewind_error(answer: &Value) -> Option<String> {
    let said = text_of(answer.get("error")).filter(|error| !error.is_empty());
    Some(match said {
        Some(error) => string::slice(error, 0, Some(300)),
        None => "Claude Code could not wind the files back".to_owned(),
    })
}

fn can_rewind(answer: &Value) -> bool {
    answer.get("canRewind") == Some(&Value::Bool(true))
}

fn count(answer: &Value, name: &str) -> Option<i64> {
    number_of(answer.get(name)).map(|count| count as i64)
}

impl FileRewinds {
    /// Claude Code's rewind of the files its edit tools changed since `checkpoint`, as a preview (`dryRun`,
    /// which names the files) or for real (which names none). Never during a turn, when Claude could be
    /// changing them still.
    async fn ask(&self, checkpoint: &str, options: Value) -> Result<Value> {
        let live = self.live.clone();
        live.check_live()?;
        if live.active_turn().is_some() || live.config_pending.get() > 0 {
            return Err(live.error(ErrorCode::RunState, "a turn is running; wind files back after it ends"));
        }
        if !is_session_id(checkpoint) {
            return Err(live.error(ErrorCode::AgentProtocol, "a file checkpoint is a message UUID"));
        }
        let checkpoint = checkpoint.to_owned();
        finish(async move {
            let asked = async { live.sdk()?.rewind_files(&checkpoint, options).await };
            asked.await.map_err(|error| {
                live.error(ErrorCode::AgentProtocol, "Claude Code did not answer the file rewind")
                    .with_details(json!({ "sdkError": error.name }))
            })
        })
        .await
    }
}

#[async_trait(?Send)]
impl FileCheckpoints for FileRewinds {
    fn session_id(&self) -> &str {
        &self.session_id
    }

    fn observe(&self, listener: FileEditListener) -> Subscription {
        self.edits.observe(listener)
    }

    async fn preview(&self, checkpoint: &str) -> Result<FileRewindPreview> {
        let answer = self.ask(checkpoint, json!({ "dryRun": true })).await?;
        if !can_rewind(&answer) {
            return Ok(FileRewindPreview {
                error: rewind_error(&answer),
                ..FileRewindPreview::default()
            });
        }
        let files = items_of(answer.get("filesChanged"));
        Ok(FileRewindPreview {
            can_rewind: true,
            error: None,
            files: files
                .iter()
                .filter_map(|file| file.as_str().map(str::to_owned))
                .collect(),
            insertions: count(&answer, "insertions"),
            deletions: count(&answer, "deletions"),
        })
    }

    async fn rewind(&self, checkpoint: &str) -> Result<FileRewindApplied> {
        let answer = self.ask(checkpoint, json!({})).await?;
        if !can_rewind(&answer) {
            return Ok(FileRewindApplied {
                error: rewind_error(&answer),
                ..FileRewindApplied::default()
            });
        }
        Ok(FileRewindApplied {
            can_rewind: true,
            error: None,
            skipped_links: count(&answer, "skippedLinks"),
        })
    }
}
