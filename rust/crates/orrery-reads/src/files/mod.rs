//! `files.stat` and `files.read` (#2534, incubating flag `remote-files`): a file's bytes, in pieces.
//! From packages/daemon/src/files/.
//!
//! What a ref names is a resolver's business: it finds the file, takes out or withholds what the run
//! protects, and answers either a reason the file is not sent or a [`ServedFile`]. What the two methods
//! promise is this module's: a piece belongs to the version the caller named, and to no other.
//!
//! Every call resolves the ref again, so nothing here remembers a decision about who may see what.
//! The caller is the guard's (`orrery_auth::guard`, the `file` resource), before any of this runs.

mod artifact;
mod media;
pub mod media_type;
pub mod name;
pub mod prepared_bodies;
pub mod protected_bytes;
pub mod run_files;

use std::rc::Rc;
use std::sync::Arc;

use orrery_base::{ErrorCode, JsonObject, OrreryError, Result, json};
use orrery_js::buffer::to_base64;
use orrery_protocol::{
    FileOmitted, FileRef, FileView, FilesReadParams, FilesReadResult, FilesStatResult, ProtocolFault,
    ProtocolOnlyErrorCode,
};
use orrery_run::orchestrator::OrchestratorControl;
use orrery_store::{Redactor, Stores, protected_needles};
use serde_json::Value;

use prepared_bodies::PreparedBodies;

/// A file as it is sent. The size and `content_hash` are of exactly these bytes.
pub struct ServedFile {
    pub name: String,
    pub media_type: String,
    pub content_hash: String,
    pub redacted: bool,
    pub bytes: Arc<Vec<u8>>,
}

pub enum ResolvedFile {
    File(ServedFile),
    Omitted(FileOmitted),
}

/// Called right before a body is read, hashed and searched whole for this caller, and not when the one
/// held for everybody answers. It may fail, which ends the call before any of that work.
pub type BeforePrepare<'a> = Option<&'a dyn Fn() -> Result<()>>;

/// What is protected in the files of `run_id`.
async fn protected_values(stores: &Stores, run_id: &str) -> Result<Vec<String>> {
    let inputs = stores.execution.get_inputs(run_id).await?;
    let mut needles = inputs.map_or_else(Vec::new, |inputs| protected_needles(&inputs.secrets));
    // An empty key of a protected object is no value to look for.
    needles.retain(|needle| !needle.is_empty());
    Ok(needles)
}

fn redactor_of(needles: Vec<String>) -> Redactor {
    let secrets: Vec<Value> = needles.into_iter().map(Value::String).collect();
    Redactor::new(&secrets)
}

/// The files of runs as bytes.
pub struct FilesModel {
    orc: Rc<dyn OrchestratorControl>,
    /// One for every kind, so the memory it may hold is one amount.
    prepared: PreparedBodies,
}

impl FilesModel {
    pub fn new(orc: Rc<dyn OrchestratorControl>) -> Self {
        FilesModel {
            orc,
            prepared: PreparedBodies::default(),
        }
    }

    /// Finds what a ref names as this daemon would send it now. A ref that names nothing fails with the
    /// not-found of its kind, the one the guard gives a caller who may not see it.
    async fn resolve(&self, r#ref: &FileRef, before: BeforePrepare<'_>) -> Result<ResolvedFile> {
        let stores = self.orc.stores();
        match r#ref {
            FileRef::Artifact(found) => artifact::resolve(stores, &self.prepared, &found.artifact_id, before).await,
            FileRef::Media(found) => media::resolve(stores, &self.prepared, found, before).await,
        }
    }

    pub async fn stat(&self, r#ref: FileRef, before: BeforePrepare<'_>) -> Result<FilesStatResult> {
        Ok(match self.resolve(&r#ref, before).await? {
            ResolvedFile::Omitted(omitted) => FilesStatResult {
                file: None,
                omitted: Some(omitted),
            },
            ResolvedFile::File(file) => {
                let size = file.bytes.len() as i64;
                let view = FileView {
                    redacted: file.redacted,
                    ..FileView::new(r#ref, file.name, file.media_type, size, file.content_hash)
                };
                FilesStatResult {
                    file: Some(view),
                    omitted: None,
                }
            }
        })
    }

    pub async fn read(&self, params: FilesReadParams, before: BeforePrepare<'_>) -> Result<FilesReadResult> {
        let FilesReadParams {
            r#ref,
            content_hash,
            offset,
            length,
        } = params;
        let file = match self.resolve(&r#ref, before).await? {
            ResolvedFile::File(file) => file,
            ResolvedFile::Omitted(FileOmitted { detail, .. }) => {
                let message = format!("this file is not sent any more: {detail}");
                return Err(OrreryError::new(ErrorCode::FileChanged, message));
            }
        };
        if file.content_hash != content_hash {
            let message = "the file changed after it was described; describe it again";
            return Err(OrreryError::new(ErrorCode::FileChanged, message)
                .with_details(json!({ "contentHash": file.content_hash })));
        }
        let size = file.bytes.len() as i64;
        if offset > size {
            let message = format!("offset {offset} is past the end of the file, which is {size} bytes");
            let details =
                JsonObject::from_iter([("offset".to_owned(), offset.into()), ("size".to_owned(), size.into())]);
            return Err(ProtocolFault::new(ProtocolOnlyErrorCode::ProtocolMessage, message)
                .with_details(details)
                .into());
        }
        // The schema holds both to zero and more, and `end` is not past the file.
        let end = offset + length.min(size - offset);
        let piece = &file.bytes[offset as usize..end as usize];
        Ok(FilesReadResult {
            content_hash,
            offset,
            data: to_base64(piece),
            size,
        })
    }
}
