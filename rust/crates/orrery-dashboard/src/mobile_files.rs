//! The files of a run on a paired phone (#2548, protocol 2.198; incubating flags `mobile-companion`
//! and `remote-files`, both): the daemon's side of `mobile.fileStat` and `mobile.filePiece`, and the
//! file names in `mobile.run` and `mobile.attention`. orrery-protocol's mobile_files.rs is the
//! contract. From packages/daemon/src/mobile-files.ts.
//!
//! There is no second way to read a file here. What a file is, what may not leave it and its bytes
//! are all `FilesModel`'s; this module decides whether this phone may have them:
//!
//! 1. **Who is asking and how often**: the read facade's own gate ([`MobileFacade::admit_device`]).
//! 2. **Which file**: an `artifact` or a `media` ref. The contract lists the kinds a phone may name,
//!    so one that `FilesModel` learns to serve later is refused here until it is added there.
//! 3. **The run**: the file's run must be in the device's scope, before the file is read and again
//!    after. A file of another run answers what one that does not exist answers.
//! 4. **The owner's grant** (`artifactBodies`) for bytes, and a type phones are sent
//!    (`MOBILE_FILE_TYPES`). Without either the phone is told the name, type and size.
//!
//! All four are asked for every piece, so revoking a phone or its grant ends a download at the next
//! one. Every failure leaves as one of the facade's fixed errors.
//!
//! **How often.** Pieces have an allowance of their own, 120 a minute: a 25 MiB file is 100 pieces
//! and fits in it, and a download neither spends nor is stopped by the allowance of the other reads.
//! What the smaller artifact allowance protects is not bytes but work: the daemon reads, searches and
//! hashes a whole file before it sends any of it, and holds the result for everybody in a cache that
//! other files push it out of. So describing a file spends one of those 20, and a piece spends one
//! each time the daemon has to prepare the file for it. However many phones take turns pushing each
//! other's files out, each can make the daemon prepare no more files in a minute than before.

#[cfg(test)]
#[path = "mobile_files_test.rs"]
mod tests;

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock, ErrorCode, Json, OrreryError, Result, json, system_clock};
use orrery_js::json::to_value;
use orrery_protocol::mobile::{
    MOBILE_MAX_PAGE_SIZE, MobileCompleteness, MobileErrorCode, MobileFileItem, MobileFileRef, MobileFiles,
};
use orrery_protocol::mobile_files::*;
use orrery_protocol::{
    ArtifactFileRef, FileOmittedReason, FileRef, FilesReadParams, FilesReadResult, FilesStatResult, MediaFileRef,
};
use orrery_reads::ReadModel;
use orrery_reads::files::run_files::{RunFileFilter, RunFiles};
use orrery_reads::files::{BeforePrepare, FileCall};
use orrery_schema::{Parse, Schema};

use crate::mobile_facade::{
    MobileBucket, MobileFacade, MobileReadAuthority, MobileRunAccess, MobileSourceAttention, Reading, bodies_granted,
    mobile_error, mobile_media_type, params_of, sanitize_mobile_error,
};

// ------------------------------------------------------------------ the names in the lists

/// The files the facade names beside a run and beside what waits on a person.
#[async_trait(?Send)]
pub trait MobileFileLists {
    /// What a run's steps made, at most `limit`.
    async fn run(&self, run_id: &str, limit: usize) -> Result<MobileFiles>;
    /// What belongs to an attention item, or `None` for one that has no files of its own.
    async fn attention(&self, item: &MobileSourceAttention) -> Result<Option<MobileFiles>>;
}

#[async_trait(?Send)]
impl MobileFileLists for ReadModel {
    async fn run(&self, run_id: &str, limit: usize) -> Result<MobileFiles> {
        let found = self.run_files.list(run_id, RunFileFilter::All, limit).await?;
        Ok(listed(found))
    }

    async fn attention(&self, item: &MobileSourceAttention) -> Result<Option<MobileFiles>> {
        let filter = match item {
            // A gate is about the artifacts its step had in hand.
            MobileSourceAttention {
                artifact_ids: Some(ids),
                ..
            } => RunFileFilter::Artifacts(ids.iter().cloned().collect()),
            // A permission ask is an agent's, in the middle of its step: what that step made so far.
            MobileSourceAttention {
                source,
                step_run_id: Some(step_run_id),
                ..
            } if source == "permission" => RunFileFilter::OfStep(step_run_id.clone()),
            _ => return Ok(None),
        };
        let limit = MOBILE_MAX_PAGE_SIZE as usize;
        Ok(Some(listed(self.run_files.list(&item.run_id, filter, limit).await?)))
    }
}

/// A run's files as the contract lists them.
fn listed(RunFiles { files, truncated }: RunFiles) -> MobileFiles {
    let found = files.len();
    // A row the contract cannot hold is left out, and the list then says that it is not whole.
    let items = files.into_iter().filter_map(|file| {
        let item = json!({
            "ref": to_value(&file.r#ref),
            "stepRunId": file.step_run_id,
            "name": file.name,
            "mediaType": mobile_media_type(&file.media_type),
            "size": file.size,
        });
        MobileFileItem::parse(&item).ok()
    });
    let items: Vec<MobileFileItem> = items.collect();
    MobileFiles {
        completeness: if truncated || items.len() < found {
            MobileCompleteness::Truncated
        } else {
            MobileCompleteness::Complete
        },
        items,
    }
}

// ------------------------------------------------------------------ the two methods

/// The files of runs: whose they are, what they are, and their bytes.
#[async_trait(?Send)]
pub trait MobileFileSource {
    /// The run a ref belongs to. `None` for an artifact that does not exist or that no step made.
    async fn owner(&self, r#ref: &FileRef) -> Result<Option<String>>;
    async fn stat(&self, r#ref: FileRef, before: BeforePrepare<'_>) -> Result<FilesStatResult>;
    async fn read(&self, params: FilesReadParams, before: BeforePrepare<'_>) -> Result<FilesReadResult>;
}

fn prepared_after(before_prepare: BeforePrepare<'_>) -> FileCall<'_> {
    FileCall {
        before_prepare,
        ..FileCall::default()
    }
}

#[async_trait(?Send)]
impl MobileFileSource for ReadModel {
    async fn owner(&self, r#ref: &FileRef) -> Result<Option<String>> {
        self.run_files.owner(r#ref).await
    }

    async fn stat(&self, r#ref: FileRef, before: BeforePrepare<'_>) -> Result<FilesStatResult> {
        self.files.stat(r#ref, prepared_after(before)).await
    }

    async fn read(&self, params: FilesReadParams, before: BeforePrepare<'_>) -> Result<FilesReadResult> {
        self.files.read(params, prepared_after(before)).await
    }
}

pub struct MobileFilesOptions {
    pub facade: Rc<MobileFacade>,
    pub files: Rc<dyn MobileFileSource>,
    /// Whether a principal may read a run: the facade's own check.
    pub access: Rc<dyn MobileRunAccess>,
    pub clock: Rc<dyn Clock>,
}

impl MobileFilesOptions {
    pub fn new(facade: Rc<MobileFacade>, files: Rc<dyn MobileFileSource>, access: Rc<dyn MobileRunAccess>) -> Self {
        MobileFilesOptions {
            facade,
            files,
            access,
            clock: system_clock(),
        }
    }
}

fn served_to_phones(media_type: &str) -> bool {
    MOBILE_FILE_TYPES.contains(&media_type)
}

/// `FILE_CHANGED` is not a mobile error. It answers what a missing file does, and the phone, which
/// knew the file a moment ago, describes it again.
fn file_error(error: &OrreryError) -> OrreryError {
    if error.is(ErrorCode::FileChanged) {
        mobile_error(MobileErrorCode::ArtifactMissing)
    } else {
        sanitize_mobile_error(error)
    }
}

fn file_ref(r#ref: &RequestedRef) -> FileRef {
    match r#ref {
        RequestedRef::Artifact(found) => FileRef::Artifact(ArtifactFileRef {
            artifact_id: found.artifact_id.clone(),
        }),
        RequestedRef::Media(found) => FileRef::Media(MediaFileRef {
            run_id: found.run_id.clone(),
            media_id: found.media_id.clone(),
        }),
    }
}

/// The ref as an answer names it: the one that was asked about.
fn answered_ref(r#ref: RequestedRef) -> MobileFileRef {
    match r#ref {
        RequestedRef::Artifact(found) => MobileFileRef::Artifact(found),
        RequestedRef::Media(found) => MobileFileRef::Media(found),
    }
}

/// An answer held to the contract: what it does not name is dropped, and one it would refuse is not sent.
fn held_to(schema: &Schema, answer: &Json) -> Result<Json> {
    let held = schema.safe_parse(answer);
    held.map_err(|_| mobile_error(MobileErrorCode::MobileUnavailable))
}

pub struct MobileFileMethods {
    options: MobileFilesOptions,
}

impl MobileFileMethods {
    pub fn new(options: MobileFilesOptions) -> Self {
        MobileFileMethods { options }
    }

    /// `mobile.fileStat`: what a file is, and whether its bytes may come to this phone.
    pub async fn stat(&self, raw: &Json, authority: &dyn MobileReadAuthority) -> Result<Json> {
        let buckets = &[MobileBucket::Reads, MobileBucket::Artifacts];
        let produce = async |read: &Reading<'_>, params| self.described(read, params).await;
        self.answer(buckets, raw, authority, produce).await
    }

    async fn described(&self, read: &Reading<'_>, params: MobileFileStatParams) -> Result<Json> {
        let asked = params.r#ref;
        let found = file_ref(&asked);
        self.visible(read, &found).await?;
        // The call itself spent one.
        let spend = self.spend(read.authority, 1);
        let FilesStatResult { file, omitted, .. } = self.options.files.stat(found.clone(), Some(&spend)).await?;
        self.visible(read, &found).await?;
        let viewer = &read.viewer;
        let context = self.options.facade.context(viewer);
        let as_of = self.options.clock.iso_now();
        let r#ref = answered_ref(asked);
        let description = file.as_ref().map(|file| MobileFileDescription {
            name: file.name.clone(),
            media_type: mobile_media_type(&file.media_type),
            size: file.size,
        });
        let answer = |result: MobileFileStatResult| held_to(&MOBILE_FILE_STAT_RESULT_SCHEMA, &to_value(&result));
        // Without the grant, why nobody is sent this file is not this phone's to know either.
        if !bodies_granted(viewer) || file.as_ref().is_some_and(|file| !served_to_phones(&file.media_type)) {
            let withheld = MobileFileStatResultWithheld {
                context,
                as_of,
                r#ref,
                file: description,
            };
            return answer(withheld.into());
        }
        let (Some(file), Some(description)) = (file, description) else {
            let Some(omitted) = omitted else {
                return Err(mobile_error(MobileErrorCode::MobileUnavailable));
            };
            let omitted = MobileFileStatResultTooLargeProtectedGone {
                context,
                as_of,
                r#ref,
                state: match omitted.reason {
                    FileOmittedReason::TooLarge => MobileFileStatResultTooLargeProtectedGoneState::TooLarge,
                    FileOmittedReason::Protected => MobileFileStatResultTooLargeProtectedGoneState::Protected,
                    FileOmittedReason::Gone => MobileFileStatResultTooLargeProtectedGoneState::Gone,
                },
            };
            return answer(omitted.into());
        };
        let available = MobileFileStatResultAvailable {
            context,
            as_of,
            r#ref,
            file: description,
            content_hash: file.content_hash,
        };
        answer(available.into())
    }

    /// `mobile.filePiece`: one piece of exactly the version named.
    pub async fn piece(&self, raw: &Json, authority: &dyn MobileReadAuthority) -> Result<Json> {
        let produce = async |read: &Reading<'_>, params| self.piece_of(read, params).await;
        self.answer(&[MobileBucket::Pieces], raw, authority, produce).await
    }

    async fn piece_of(&self, read: &Reading<'_>, params: MobileFilePieceParams) -> Result<Json> {
        let MobileFilePieceParams {
            r#ref: asked,
            content_hash,
            offset,
            length,
        } = params;
        let viewer = &read.viewer;
        let forbidden = || Err(mobile_error(MobileErrorCode::AuthForbidden));
        if !bodies_granted(viewer) {
            return forbidden();
        }
        let found = file_ref(&asked);
        self.visible(read, &found).await?;
        let spend = self.spend(read.authority, 0);
        let described = self.options.files.stat(found.clone(), Some(&spend)).await?;
        let Some(file) = described.file.filter(|file| file.content_hash == content_hash) else {
            return Err(mobile_error(MobileErrorCode::ArtifactMissing));
        };
        if !served_to_phones(&file.media_type) {
            return forbidden();
        }
        let wanted = FilesReadParams {
            r#ref: found.clone(),
            content_hash,
            offset,
            length,
        };
        let piece = self.options.files.read(wanted, Some(&spend)).await?;
        self.visible(read, &found).await?;
        let result = MobileFilePieceResult {
            context: self.options.facade.context(viewer),
            content_hash: piece.content_hash,
            offset: piece.offset,
            data: piece.data,
            size: piece.size,
        };
        held_to(&MOBILE_FILE_PIECE_RESULT_SCHEMA, &to_value(&result))
    }

    /// One of the phone's artifact reads for each file the daemon prepares, after the first `paid`.
    fn spend(&self, authority: &dyn MobileReadAuthority, paid: usize) -> impl Fn() -> Result<()> {
        let paid = Cell::new(paid);
        move || match paid.get().checked_sub(1) {
            Some(left) => {
                paid.set(left);
                Ok(())
            }
            None => {
                let facade = &self.options.facade;
                facade.admit_device(authority, &[MobileBucket::Artifacts]).map(drop)
            }
        }
    }

    /// Fails unless the device is still who it was and the run of `found` is in its scope, now.
    async fn visible(&self, read: &Reading<'_>, found: &FileRef) -> Result<()> {
        let allowed = match self.options.files.owner(found).await? {
            Some(run_id) => self.options.access.allows_run(&read.viewer.principal, &run_id).await?,
            None => false,
        };
        read.check()?;
        if allowed {
            Ok(())
        } else {
            Err(mobile_error(MobileErrorCode::ArtifactMissing))
        }
    }

    /// One call, start to finish: who is asking and how often, then the parameters, then the answer,
    /// with the device's authority asked again after each wait and once more at the end.
    async fn answer<P: Parse>(
        &self,
        buckets: &[MobileBucket],
        raw: &Json,
        authority: &dyn MobileReadAuthority,
        produce: impl AsyncFnOnce(&Reading<'_>, P) -> Result<Json>,
    ) -> Result<Json> {
        let answered = async {
            let viewer = self.options.facade.admit_device(authority, buckets)?;
            let params = params_of(raw)?;
            let read = Reading { viewer, authority };
            let result = produce(&read, params).await?;
            authority.seen(&read.viewer).await;
            read.check()?;
            Ok(result)
        };
        answered.await.map_err(|error: OrreryError| file_error(&error))
    }
}
