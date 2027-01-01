//! Undoing what a publish, a delete or a rename wrote when it fails.

use orrery_base::{OrreryError, Result};
use orrery_sys::fs;

use super::{Drafts, MAX_TEXT};
use crate::refusals::{invalid, one_or};
use crate::source_files::{atomic_source, if_present, read_bounded};

/// The files a failed attempt could not put back, each with why. A step that cannot be undone is
/// not swallowed: the refusal says which file is left behind, so nobody mistakes a half-published
/// workflow for a clean one.
pub(super) struct Undo<'a> {
    drafts: &'a Drafts,
    left: Vec<String>,
}

/// The first and last part of the refusal, between which the cause and the files are named.
pub(super) struct Failed {
    pub what: &'static str,
    pub undoing: &'static str,
    pub remedy: fn(&'static str) -> String,
}

impl<'a> Undo<'a> {
    pub fn new(drafts: &'a Drafts) -> Self {
        Self {
            drafts,
            left: Vec::new(),
        }
    }

    /// Undoes one write, only while the bytes on disk are still the ones that were written: a file
    /// somebody else has replaced since is theirs.
    pub async fn write(&mut self, path: &str, text: &str, previous: Option<&str>) {
        let undone = async {
            if if_present(read_bounded(path, MAX_TEXT).await)?.as_deref() != Some(text) {
                return Ok(());
            }
            match previous {
                None => Ok(fs::unlink(path).await?),
                Some(previous) => atomic_source(path, previous, false).await,
            }
        }
        .await;
        self.note(path, undone);
    }

    /// Puts back a file that was removed, unless something has since been written there.
    pub async fn removal(&mut self, path: &str, text: &str) {
        match atomic_source(path, text, true).await {
            Err(error) if error.is_errno("EEXIST") => {}
            put_back => self.note(path, put_back),
        }
    }

    fn note(&mut self, path: &str, undone: Result<()>) {
        if let Err(error) = undone {
            self.left
                .push(format!("{} ({})", self.drafts.shown(path), error.message()));
        }
    }

    /// What the attempt fails with: its cause, or what is left behind.
    pub fn failure(self, cause: OrreryError, failed: &Failed) -> OrreryError {
        if self.left.is_empty() {
            return cause;
        }
        let files = one_or(self.left.len(), "that file", "those files");
        invalid(format!(
            "{} failed ({}) and could not {} {}. {}",
            failed.what,
            cause.message(),
            failed.undoing,
            self.left.join("; "),
            (failed.remedy)(files),
        ))
    }
}
