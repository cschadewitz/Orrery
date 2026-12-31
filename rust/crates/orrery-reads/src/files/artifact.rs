//! An artifact as a file (#2534): the protected read of `artifacts.get`, for any artifact and as bytes.
//!
//! Text is sent with the run's protected values replaced. A file that is not text and holds one is
//! not sent, because the value cannot be taken out of it (`protected_bytes.rs` says what a search
//! does not find). Text is what the producer says is text and what is valid UTF-8; the rest is
//! searched as it is, whatever its type.
//!
//! What is protected may change while a run goes on. So the values are read on every call, and a
//! prepared body is used only under a digest of the ones it was prepared with: a value added between two
//! pieces changes what is sent, and the next piece is refused as another version. The digest also has
//! the identity of the stored body, so one that is gone or was replaced is not sent from memory.

use std::rc::Rc;

use orrery_auth::errors::artifact_not_found;
use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_core::util::hash::{sha256, sha256_bytes};
use orrery_model::Artifact;
use orrery_protocol::{FILE_MAX_BYTES, FileOmitted, FileOmittedReason, is_text_media_type};
use orrery_store::{Redactor, Stores, protected_needles};
use serde_json::Value;

use super::media_type::{MEDIA_HEAD_BYTES, served_media_type};
use super::name::{Named, safe_file_name};
use super::prepared_bodies::{Body, Prepared, PreparedBodies};
use super::protected_bytes::{Redacted, holds_protected, redact_text_bytes};
use super::{ResolvedFile, ServedFile};
use crate::read_model::require_artifact_readable;

fn too_large(what: &str) -> FileOmitted {
    FileOmitted {
        reason: FileOmittedReason::TooLarge,
        detail: format!("{what}, more than the {FILE_MAX_BYTES} bytes a daemon sends"),
    }
}

fn protected() -> FileOmitted {
    FileOmitted {
        reason: FileOmittedReason::Protected,
        detail: "this file holds a value its run protects, and is not text that the value could be taken out of"
            .to_owned(),
    }
}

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
    // A file may have 256 MiB: everything else this daemon does goes on beside it.
    let prepared = tokio::task::spawn_blocking(move || prepare_body(stored, &needles, &declared));
    prepared.await.map_err(OrreryError::foreign)
}

fn prepare_body(stored: Vec<u8>, needles: &[String], declared: &str) -> Prepared {
    let max = FILE_MAX_BYTES as usize;
    if stored.len() > max {
        return Prepared::Omitted(too_large(&format!("{} bytes", stored.len())));
    }
    let mut bytes = stored;
    let mut redacted = false;
    if !needles.is_empty() {
        if is_text_media_type(declared) && std::str::from_utf8(&bytes).is_ok() {
            match redact_text_bytes(&bytes, needles, max) {
                Redacted::Unchanged => {}
                Redacted::Changed(safe) => {
                    bytes = safe;
                    redacted = true;
                }
                Redacted::TooLarge => {
                    return Prepared::Omitted(too_large("with its protected values replaced this file is"));
                }
            }
        } else if holds_protected(&bytes, needles) {
            return Prepared::Omitted(protected());
        }
    }
    Prepared::Body(Body {
        content_hash: sha256_bytes(&bytes),
        media_type: served_media_type(declared, &bytes[..bytes.len().min(MEDIA_HEAD_BYTES)]),
        redacted,
        bytes: bytes.into(),
    })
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
    let inputs = stores.execution.get_inputs(&artifact.produced_by.run_id).await?;
    let mut needles = inputs.map_or_else(Vec::new, |inputs| protected_needles(&inputs.secrets));
    // An empty key of a protected object is no value to look for.
    needles.retain(|needle| !needle.is_empty());
    let mut sorted: Vec<&String> = needles.iter().collect();
    sorted.sort();
    let from = json!([body, artifact.media_type, sorted]);
    Ok(Now {
        revision: sha256(&orrery_js::json::stringify(&from)),
        needles,
        stored: body.is_some(),
    })
}

pub(super) async fn resolve(stores: &Rc<Stores>, prepared: &PreparedBodies, artifact_id: &str) -> Result<ResolvedFile> {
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
            .get(&key, &revision, || prepare(&artifact, needles.clone(), stores))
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
        let secrets: Vec<Value> = needles.into_iter().map(Value::String).collect();
        let redactor = Redactor::new(&secrets);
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
