//! A picture or recording an agent returned, as a file (#2536): found by the run whose log names it.
//!
//! It is not text, so a value the run protects cannot be taken out of it. It was searched when it was
//! kept, and is searched again here, for a value the run learned later. What is protected is read on
//! every call, as for an artifact (`artifact.rs`), and the log is read again only when a body is
//! prepared: an event never changes, so what it named stays named. The held body is used only while
//! the store has the same file it was read from.

use std::rc::Rc;

use orrery_auth::errors::media_not_found;
use orrery_base::{OrreryError, Result, json};
use orrery_core::util::hash::sha256;
use orrery_protocol::{FileOmitted, FileOmittedReason, MediaFileRef};
use orrery_store::{EventRange, Stores};

use super::name::{Named, safe_file_name};
use super::prepared_bodies::{Body, Prepared, PreparedBodies};
use super::protected_bytes::holds_protected;
use super::{BeforePrepare, ResolvedFile, ServedFile, protected_values, redactor_of};
use crate::run_media::{may_name_media, read_run_media};

fn omitted(reason: FileOmittedReason, detail: &str) -> Prepared {
    Prepared::Omitted(FileOmitted {
        reason,
        detail: detail.to_owned(),
    })
}

async fn prepare(r#ref: &MediaFileRef, needles: Vec<String>, stores: &Stores) -> Result<Prepared> {
    let Some(media) = read_run_media(stores, &r#ref.run_id, &r#ref.media_id).await? else {
        return Err(media_not_found(&r#ref.run_id, &r#ref.media_id));
    };
    let Some(bytes) = media.bytes else {
        return Ok(omitted(
            FileOmittedReason::Gone,
            "the store no longer has this picture or recording whole",
        ));
    };
    // Everything else this daemon does goes on beside the search.
    let search = tokio::task::spawn_blocking(move || (holds_protected(&bytes, &needles), bytes));
    let (protected, bytes) = search.await.map_err(OrreryError::foreign)?;
    if protected {
        return Ok(omitted(
            FileOmittedReason::Protected,
            "this picture or recording holds a value its run protects",
        ));
    }
    Ok(Prepared::Body(Body {
        bytes: bytes.into(),
        content_hash: media.content_hash,
        media_type: media.media_type,
        name: Some(media.name),
        stored: media.stored,
        redacted: false,
    }))
}

/// What is protected now, and a digest of it.
async fn protected_now(stores: &Stores, run_id: &str) -> Result<(Vec<String>, String)> {
    let needles = protected_values(stores, run_id).await?;
    let mut sorted: Vec<&String> = needles.iter().collect();
    sorted.sort();
    let revision = sha256(&orrery_js::json::stringify(&json!(sorted)));
    Ok((needles, revision))
}

pub(super) async fn resolve(
    stores: &Rc<Stores>,
    prepared: &PreparedBodies,
    r#ref: &MediaFileRef,
    before: BeforePrepare<'_>,
) -> Result<ResolvedFile> {
    let MediaFileRef { run_id, media_id } = r#ref;
    if !may_name_media(run_id, media_id) {
        return Err(media_not_found(run_id, media_id));
    }
    // It fails when the run's history may not be read.
    let first = EventRange {
        limit: Some(1),
        ..EventRange::default()
    };
    stores.events.read_range(run_id, first).await?;

    let key = format!("media:{run_id}:{media_id}");
    let mut current = protected_now(stores, run_id).await?;
    loop {
        let (needles, revision) = current;
        let made = prepared
            .get(&key, &revision, async || {
                before.map_or(Ok(()), |before| before())?;
                prepare(r#ref, needles.clone(), stores).await
            })
            .await?;
        // A value may have been added while the body was prepared.
        current = protected_now(stores, run_id).await?;
        if current.1 != revision {
            continue;
        }
        let body = match made {
            Prepared::Omitted(omitted) => return Ok(ResolvedFile::Omitted(omitted)),
            Prepared::Body(body) => body,
        };
        let stored = match &stores.media {
            Some(store) => store.identity(&body.content_hash).await?,
            None => None,
        };
        if stored != body.stored {
            prepared.forget(&key);
            continue;
        }
        let redactor = redactor_of(needles);
        let named = Named {
            name: body.name.as_deref().unwrap_or_default(),
            path: None,
            media_type: &body.media_type,
        };
        return Ok(ResolvedFile::File(ServedFile {
            name: safe_file_name(named, |text| redactor.text(text)),
            media_type: body.media_type,
            content_hash: body.content_hash,
            redacted: false,
            bytes: body.bytes,
        }));
    }
}
