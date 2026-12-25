//! The desktop app's switch of its own workspace's store to SQLite (#339), in place, by the daemon the
//! app launches, on the start the app asks for it. From packages/cli/src/desktop-sqlite-switch.ts.
//!
//! In a workspace in general, an in-place switch cannot keep out a released Orrery that is already
//! running (an idle daemon, a command between two writes), so the CLI never offers one and converts
//! into a new store instead (`orrery store sqlite convert`). The app's own workspaces are different:
//! every supported Orrery that may write one (0.7.0 and later, the versions that know app workspaces)
//! must first hold the workspace's kernel-lifetime writer fence with a launch the app granted, and only
//! one writer holds it at a time. So the daemon holding that fence knows no other supported Orrery
//! writes the store, and the switch runs under it, checked throughout. An Orrery from before 0.7
//! pointed at an app workspace by hand is outside what is supported: the legacy fence turns it away if
//! it starts after the switch, but one already running is not seen. The app's layout (its store is
//! always `.orrery`, its config is pinned by its ownership claim) stays as it is. Windows stays refused
//! (#947).

use std::rc::Rc;

use orrery_base::Result;
use orrery_protocol::first_run_fence::FirstRunWriterHold;
use orrery_protocol::{StoreStatusLastSwitch, StoreStatusLastSwitchStatus, StoreStatusLastSwitchTo as Target};
use orrery_store_format::store_format::{StoreFormatReason, store_format_error, store_format_reason};
use orrery_store_format::store_format_switch::{
    SwitchOptions, SwitchOutcome, switch_store_to_files, switch_store_to_sqlite,
};

use crate::desktop_carryover::WriterFence;
use crate::store_privacy::store_privacy;

/// What the app asks for with `ORRERY_STORE_SWITCH` on one daemon launch (daemon-process.ts):
/// `sqlite:<claim hash>`, or `files:<claim hash>` for the switch back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreSwitchRequest {
    pub to: Target,
    /// The first-run claim of the daemon the app stopped exactly for the switch.
    pub after: String,
}

/// The request a value of `ORRERY_STORE_SWITCH` names, or `None` when it is not one.
pub fn parse_store_switch_request(value: &str) -> Option<StoreSwitchRequest> {
    let (to, after) = value.split_once(':')?;
    let to = match to {
        "sqlite" => Target::Sqlite,
        "files" => Target::Files,
        _ => return None,
    };
    let hash = after.len() == 64 && after.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    hash.then(|| StoreSwitchRequest {
        to,
        after: after.to_owned(),
    })
}

/// Switch `store_dir` to SQLite, or back to files, under `writer`'s fence, or refuse and leave it where
/// it is (any backup taken first is kept). A refusal while this launch still holds the fence is an
/// outcome, not an error: the daemon goes on starting on the backend the store still records. A lost
/// fence is an error (`FENCE_LOST`, after the switch was undone): this launch is no longer the
/// workspace's writer and must not open the store at all. Anything else (a failed write) is an error
/// too, and the switch's journal makes the next start finish or undo it.
///
/// `options` holds what only tests set; its fence and privacy are replaced.
pub async fn desktop_sqlite_switch(
    store_dir: &str,
    writer: Option<&FirstRunWriterHold>,
    request: &StoreSwitchRequest,
    options: SwitchOptions,
) -> Result<StoreStatusLastSwitch> {
    let to_sqlite = request.to == Target::Sqlite;
    let (target, stays) = if to_sqlite {
        ("SQLite", "files")
    } else {
        ("files", "SQLite")
    };
    let ended = |status| StoreStatusLastSwitch {
        to: Some(request.to),
        ..StoreStatusLastSwitch::new(status)
    };
    let refused = |reason: StoreFormatReason, message: String| StoreStatusLastSwitch {
        reason: Some(reason.as_str().to_owned()),
        message: Some(message),
        ..ended(StoreStatusLastSwitchStatus::Refused)
    };
    let fence_lost = |outcome: String| {
        store_format_error(
            StoreFormatReason::FenceLost,
            format!(
                "This Orrery no longer provably holds the only write access to {store_dir}, so it does not open the store. The switch to {target} {outcome} and the store stays on {stays}. Start Orrery again."
            ),
            store_dir,
        )
    };
    let Some(writer) = writer else {
        let how = if to_sqlite {
            "switched in place. Use `orrery store sqlite convert`, which converts into a new store and leaves this one as it is."
        } else {
            "switched back to files in place."
        };
        return Ok(refused(
            StoreFormatReason::SwitchRefused,
            format!("{store_dir} is not one of the desktop app's own workspaces, so it is not {how}"),
        ));
    };
    // A launch that no longer holds the fence must not open the store at all, whatever it was asked.
    if !writer.check() {
        return Err(fence_lost("was not started".to_owned()));
    }
    // Only the launch directly after the exact stop the app made for the switch: a request that
    // outlived that stop (another launch came between, the workspace was replaced) is refused, and this
    // launch, still the writer, starts where the store is.
    if writer.previous.as_ref() != Some(&request.after) {
        return Ok(refused(
            StoreFormatReason::SwitchRefused,
            format!(
                "The switch to {target} was asked for another start of {store_dir} than this one, so the store stays on {stays}. Ask for it again."
            ),
        ));
    }
    let options = SwitchOptions {
        fence: Some(Rc::new(WriterFence(writer.clone()))),
        privacy: store_privacy(),
        ..options
    };
    let switched = if to_sqlite {
        switch_store_to_sqlite(store_dir, options).await
    } else {
        switch_store_to_files(store_dir, options).await
    };
    match switched {
        Ok(SwitchOutcome::Switched { .. }) => Ok(ended(StoreStatusLastSwitchStatus::Switched)),
        Ok(SwitchOutcome::Current { .. }) => Ok(ended(StoreStatusLastSwitchStatus::Current)),
        Err(error) => match store_format_reason(&error) {
            None | Some(StoreFormatReason::Interrupted | StoreFormatReason::FenceLost) => Err(error),
            Some(reason) if !writer.check() => Err(fence_lost(format!("was refused ({})", reason.as_str()))),
            Some(reason) => Ok(refused(reason, error.message().to_owned())),
        },
    }
}
