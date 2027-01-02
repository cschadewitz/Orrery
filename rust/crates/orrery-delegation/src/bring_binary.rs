//! A delegated run's binary deliverable, brought to where the step collects it (#2543, incubating flag
//! `remote-files`): a picture, a PDF, an archive, as the text ones come with `artifacts.get`. From
//! packages/daemon/src/delegation/bring-binary.ts.
//!
//! It is the artifact the remote run recorded, by id and hash: a file whose hash is not the record's is
//! refused, and one that came only in part is never at the deliverable's path ([`crate::remote_file`],
//! `HostFileSystem::write_file_bytes`). From there on it is any agent's output: the step reads it, and its
//! limits and its search for protected values apply.
//!
//! A remote that cannot or will not send it does not fail the step here. The answer is then the sentence that
//! says so, and the step finds the deliverable missing, as it always did.

use std::rc::Rc;

use orrery_base::{OrreryError, Result};
use orrery_contracts::agents::{HostFileSystem, TurnDeliverable, WriteBytesSource};
use orrery_protocol::{ArtifactFileRef, ArtifactView, FILE_MAX_BYTES, FileOmittedReason, FileRef, FileView};

use crate::remote_client::RemoteFault;
use crate::remote_file::{
    ConnectionCall, RemoteFileChanged, RemoteFileInvalid, RemoteFileLimits, RemoteFilePieces, describe_remote_file,
};

/// Why a remote describes a file and does not send it, in this daemon's words.
fn not_sent(reason: FileOmittedReason) -> String {
    match reason {
        FileOmittedReason::TooLarge => {
            let most = FILE_MAX_BYTES / (1024 * 1024);
            format!("it is larger than the {most} MiB a daemon sends")
        }
        FileOmittedReason::Protected => "it holds a value its run protects".to_owned(),
        FileOmittedReason::Gone => "it does not have the file any more".to_owned(),
    }
}

/// How often a file that changed under the read is described again.
const DESCRIBED_AGAIN: u32 = 2;

pub struct BringBinary<'a> {
    pub call: ConnectionCall,
    /// Whether the remote's `hello` lists both `files.*` methods.
    pub sends_files: bool,
    pub artifact: &'a ArtifactView,
    pub deliverable: &'a TurnDeliverable,
    pub fs: Rc<dyn HostFileSystem>,
    /// The remote's name and its id in this daemon's config, for the sentences.
    pub remote_name: &'a str,
    pub profile: &'a str,
    pub limits: RemoteFileLimits,
}

/// Why the remote does not send files, as a sentence with what to do; `None` when that is not why.
pub fn files_refused(error: &OrreryError, remote_name: &str, profile: &str) -> Option<String> {
    match RemoteFault::of(error)?.code.as_str() {
        "PROTOCOL_METHOD" | "PROTOCOL_MESSAGE" => Some(cannot_send_files(remote_name)),
        "AUTH_FORBIDDEN" => Some(format!(
            "This daemon's credential for {remote_name} may not read files there. With `remote-files` on there, run `orrery remote enroll {profile} --issue` here to get one that may."
        )),
        _ => None,
    }
}

pub fn cannot_send_files(remote_name: &str) -> String {
    format!(
        "The Orrery on {remote_name} does not send files. Update it if it is older than this one, and turn on `remote-files` there."
    )
}

/// Brings the artifact's bytes to the deliverable's path, or answers why they did not come.
pub async fn bring_binary(bring: BringBinary<'_>) -> Result<Option<String>> {
    let BringBinary {
        artifact,
        deliverable,
        remote_name,
        ..
    } = bring;
    if !bring.sends_files {
        return Ok(Some(cannot_send_files(remote_name)));
    }
    if deliverable.media_type.is_none() {
        let media_type = &artifact.media_type;
        let called = deliverable.name.as_ref().unwrap_or(&deliverable.kind);
        return Ok(Some(format!(
            "It is {media_type}, a binary file, and this step takes text there. Declare that `mediaType` for {called} in this workflow."
        )));
    }
    match bring.described_and_written().await {
        Err(error) => match files_refused(&error, remote_name, bring.profile) {
            Some(refused) => Ok(Some(refused)),
            None => Err(error),
        },
        brought => brought,
    }
}

impl BringBinary<'_> {
    async fn described_and_written(&self) -> Result<Option<String>> {
        let r#ref = FileRef::Artifact(ArtifactFileRef {
            artifact_id: self.artifact.id.clone(),
        });
        for again in 0.. {
            let described = describe_remote_file(&self.call, &r#ref, &self.limits).await?;
            let Some(file) = described.file else {
                let Some(omitted) = described.omitted else {
                    return Err(RemoteFileInvalid::error("the file was not described"));
                };
                let why = not_sent(omitted.reason);
                return Ok(Some(format!("{} does not send it: {why}.", self.remote_name)));
            };
            if Some(&file.content_hash) != self.artifact.content_hash.as_ref() {
                return Err(RemoteFileInvalid::error("digest"));
            }
            match self.write(r#ref.clone(), &file).await {
                Ok(()) => return Ok(None),
                Err(error) if RemoteFileChanged::of(&error).is_none() || again == DESCRIBED_AGAIN => {
                    return Err(error);
                }
                Err(_) => {}
            }
        }
        unreachable!("the last time ends the loop")
    }

    async fn write(&self, r#ref: FileRef, file: &FileView) -> Result<()> {
        let source = WriteBytesSource {
            size: file.size.unsigned_abs(),
            pieces: Box::new(RemoteFilePieces::new(
                self.call.clone(),
                r#ref,
                file,
                self.limits.clone(),
            )),
            signal: self.limits.signal.clone(),
        };
        self.fs.write_file_bytes(&self.deliverable.path, source).await
    }
}
