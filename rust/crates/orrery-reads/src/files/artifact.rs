//! An artifact as a file (#2534): the protected read of `artifacts.get`, for any artifact and as bytes.
//!
//! Text is sent with the run's protected values replaced. A file that is not text and holds one is
//! not sent, because the value cannot be taken out of it (`prepare.rs`). What is text is the
//! producer's word.
//!
//! What is protected may change while a run goes on. So the values are read on every call, and a
//! prepared body is used only under a digest of the ones it was prepared with: a value added between two
//! pieces changes what is sent, and the next piece is refused as another version. The digest also has
//! the identity of the stored body, so one that is gone or was replaced is not sent from memory.

use std::rc::Rc;

use orrery_auth::errors::artifact_not_found;
use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_core::util::hash::sha256;
use orrery_model::Artifact;
use orrery_protocol::{FILE_MAX_BYTES, FileOmitted, FileOmittedReason};
use orrery_store::Stores;

use super::name::{Named, safe_file_name};
use super::prepare::{prepare_bytes, too_large};
use super::prepared_bodies::{Prepared, PreparedBodies};
use super::{BeforePrepare, ResolvedFile, ServedFile, protected_values, redactor_of};
use crate::read_model::require_artifact_readable;

fn gone() -> FileOmitted {
    FileOmitted {
        reason: FileOmittedReason::Gone,
        detail: "the store has a record of this file but no longer has its contents".to_owned(),
    }
}

/// The store names the artifact in this error, and the name is not redacted there.
fn without_name(error: OrreryError, artifact: &Artifact) -> OrreryError {
    if !error.is(ErrorCode::ArtifactInvalid) {
        return error;
    }
    let message = "the stored contents of this file do not match its recorded hash";
    OrreryError::new(ErrorCode::ArtifactInvalid, message).with_details(json!({ "artifactId": artifact.id }))
}

async fn prepare(artifact: &Artifact, needles: Vec<String>, stores: &Stores) -> Result<Prepared> {
    let stored = match stores.artifacts.bytes(&artifact.id).await {
        Ok(stored) => stored,
        Err(error) if error.is(ErrorCode::ArtifactMissing) => return Ok(Prepared::Omitted(gone())),
        Err(error) => return Err(without_name(error, artifact)),
    };
    let declared = artifact.media_type.clone();
    let prepared = tokio::task::spawn_blocking(move || prepare_bytes(stored, &declared, &needles));
    prepared.await.map_err(OrreryError::foreign)
}

/// What a body is prepared from, as it is now.
struct Now {
    needles: Vec<String>,
    revision: String,
    stored: bool,
}

async fn now(artifact: &Artifact, stores: &Stores) -> Result<Now> {
    let identity = stores.artifacts.body_identity(artifact).await;
    let body = identity.map_err(|error| without_name(error, artifact))?;
    let needles = protected_values(stores, &artifact.produced_by.run_id).await?;
    let mut sorted: Vec<&String> = needles.iter().collect();
    sorted.sort();
    let from = json!([body, artifact.media_type, sorted]);
    Ok(Now {
        revision: sha256(&orrery_js::json::stringify(&from)),
        needles,
        stored: body.is_some(),
    })
}

pub(super) async fn resolve(
    stores: &Rc<Stores>,
    prepared: &PreparedBodies,
    artifact_id: &str,
    before: BeforePrepare<'_>,
) -> Result<ResolvedFile> {
    let Some(artifact) = stores.artifacts.get(artifact_id).await? else {
        return Err(artifact_not_found(&json!({ "artifactId": artifact_id })));
    };
    require_artifact_readable(stores, &artifact).await?;
    if artifact.size > FILE_MAX_BYTES {
        return Ok(ResolvedFile::Omitted(too_large(&format!("{} bytes", artifact.size))));
    }

    let key = format!("artifact:{}", artifact.id);
    let mut current = now(&artifact, stores).await?;
    loop {
        if !current.stored {
            prepared.forget(&key);
            return Ok(ResolvedFile::Omitted(gone()));
        }
        let Now { needles, revision, .. } = current;
        let made = prepared
            .get(&key, &revision, async || {
                before.map_or(Ok(()), |before| before())?;
                prepare(&artifact, needles.clone(), stores).await
            })
            .await?;
        // A large body takes a while to prepare, and in it a value may be added or the store lose the body.
        current = now(&artifact, stores).await?;
        if current.revision != revision {
            continue;
        }
        let body = match made {
            Prepared::Omitted(omitted) => return Ok(ResolvedFile::Omitted(omitted)),
            Prepared::Body(body) => body,
        };
        let redactor = redactor_of(needles);
        let named = Named {
            name: &artifact.name,
            path: artifact.path.as_deref(),
            media_type: &body.media_type,
        };
        return Ok(ResolvedFile::File(ServedFile {
            name: safe_file_name(named, |text| redactor.text(text)),
            media_type: body.media_type,
            content_hash: body.content_hash,
            redacted: body.redacted,
            bytes: body.bytes,
        }));
    }
}
