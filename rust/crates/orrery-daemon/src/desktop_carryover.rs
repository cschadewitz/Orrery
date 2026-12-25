//! Automatic store carryover for the desktop app's bundled daemon after an update (#897), from
//! packages/cli/src/desktop-carryover.ts.

use std::rc::Rc;

use orrery_base::Result;
use orrery_protocol::first_run_fence::FirstRunWriterHold;
use orrery_store_format::store_format::{
    CarryoverAuthority, StoreFormatMode, StoreFormatOptions, StoreFormatOutcome, StoreFormatStatus, StoreWriteFence,
    enter_store_format,
};

use crate::store_privacy::store_privacy;
use crate::update_handoff::{claim_update_handoff, spend_same_format_handoff, spend_update_handoff};

/// The first-run writer fence as the store asks for it.
pub struct WriterFence(pub FirstRunWriterHold);

impl StoreWriteFence for WriterFence {
    fn check(&self) -> bool {
        self.0.check()
    }
}

/// Automatic carryover on the first start after a desktop update (#897), or `None` to keep refusing.
/// Only a first-run writer that holds the store's kernel-lifetime fence, whose claim directly follows
/// the claim of the daemon the updater stopped, and which is the version the update installed, gets
/// one; the fence it holds is checked throughout the carryover.
pub fn desktop_carryover(hold: &FirstRunWriterHold, app_version: &str) -> Result<Option<CarryoverAuthority>> {
    let Ok(claimed) = claim_update_handoff(Some(hold), app_version)? else {
        return Ok(None);
    };
    let writer = hold.clone();
    Ok(Some(CarryoverAuthority {
        fence: Rc::new(WriterFence(hold.clone())),
        privacy: store_privacy(),
        // Done or refused: the handoff is spent either way. An interrupted carryover keeps it, bound
        // to this writer's claim, so the next start retries under the same proof. Only while the same
        // fence still holds and the record is exactly the one this writer claimed: once that proof is
        // gone, this process changes nothing in the store, the record included.
        settle: Rc::new(move |_| {
            let spent = spend_update_handoff(&writer, |current| *current == claimed);
            Box::pin(async { spent.map(drop) })
        }),
        after_copy: None,
    }))
}

/// The daemon's store format gate (#566, #897): refuse what this build cannot open, carry an older
/// store forward only under [`desktop_carryover`]'s proof, whose guarded `settle` alone cleans up
/// after a carryover. When the format was already current, a handoff for that update is spent only if
/// this writer provably owns that exact record.
pub async fn enter_daemon_store_format(
    store_dir: &str,
    writer: Option<&FirstRunWriterHold>,
    version: &str,
    mode: StoreFormatMode,
) -> Result<StoreFormatOutcome> {
    let mut options = StoreFormatOptions::new(version, mode);
    // Windows: keep the store's backup slots in place for a later carryover (#910).
    options.privacy = store_privacy();
    if let Some(writer) = writer {
        let (writer, version) = (writer.clone(), version.to_owned());
        options.carryover = Some(Rc::new(move || {
            let authority = desktop_carryover(&writer, &version);
            Box::pin(async { authority })
        }));
    }
    let outcome = enter_store_format(store_dir, options).await?;
    if let Some(writer) = writer
        && !matches!(outcome.status, StoreFormatStatus::Carried { .. })
    {
        spend_same_format_handoff(writer)?;
    }
    Ok(outcome)
}
