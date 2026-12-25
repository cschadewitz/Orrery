//! What must be settled before anything opens the store, in this order: the first run's fence, the
//! store's format, a switch of its backend that the app asked for, and this process's registration as a
//! writer.

use orrery_base::{ErrorCode, Logger, OrreryError, Result, json};
use orrery_guards::permissions::assert_one_sidecar;
use orrery_protocol::first_run_fence::{FirstRunWriterHold, enter_first_run_writer};
use orrery_protocol::{
    StoreStatus, StoreStatusBackend, StoreStatusFilesSwitch, StoreStatusLastSwitch, StoreStatusLastSwitchStatus,
    StoreStatusLastSwitchTo, StoreStatusSqliteSwitch,
};
use orrery_store::{StoreBackend, StoreWriterHold, hold_store_writer, recorded_store_backend};
use orrery_store_format::store_format::StoreFormatMode;
use orrery_store_format::store_format_switch::SwitchOptions;

use crate::closed_first_run_inspection::enter_closed_first_run_inspection;
use crate::config_file::LoadedConfig;
use crate::desktop_carryover::enter_daemon_store_format;
use crate::desktop_sqlite_switch::{desktop_sqlite_switch, parse_store_switch_request};
use crate::launch::Launch;
use crate::update_bootstrap::UpdateBootstrap;

/// A store this process may open, and how.
pub struct StoreOpening {
    pub backend: StoreBackend,
    /// A closed update start looks at the store and changes nothing in it.
    pub read_only: bool,
    /// The fence of the app's own workspace, held for as long as this process runs.
    pub writer: Option<FirstRunWriterHold>,
    /// A writer registers for as long as it has the store open (#339), so a switch of the store's
    /// metadata backend never runs beside it, idle or not.
    pub registration: Option<StoreWriterHold>,
    /// What `hello` says about the store. A closed update start says nothing.
    pub status: Option<StoreStatus>,
}

pub async fn settle_store(
    loaded: &LoadedConfig,
    launch: &Launch,
    update: &UpdateBootstrap,
    logger: &dyn Logger,
) -> Result<StoreOpening> {
    let config_dir = &loaded.config_dir;
    let store_dir = &loaded.store_dir();
    let version = launch.version();
    assert_one_sidecar(config_dir).await?;
    update.enter(config_dir, store_dir).await?;
    if update.is_closed() {
        if !loaded.config.plugins.is_empty() {
            return Err(OrreryError::new(
                ErrorCode::ConfigInvalid,
                "Closed replacement cannot execute uncertified plugin initialization",
            ));
        }
        enter_closed_first_run_inspection(config_dir, store_dir, || {
            update.owns_configured_roots(config_dir, store_dir)
        })
        .await?;
        return Ok(StoreOpening {
            // Only a check: this build must be able to read the store.
            backend: enter_daemon_store_format(store_dir, None, version, StoreFormatMode::Read)
                .await?
                .backend,
            read_only: true,
            writer: None,
            registration: None,
            status: None,
        });
    }
    let writer = enter_first_run_writer(config_dir, store_dir, launch.first_run_launch.as_deref()).await?;
    // Before any reader or writer of the store (#566): refuse one this build cannot open, including an
    // older format, which only `orrery store carry-forward` converts, or the desktop app's daemon on
    // the first start after an update while it holds the store's writer fence (#897).
    let format = enter_daemon_store_format(store_dir, writer.as_ref(), version, StoreFormatMode::Write).await?;
    let mut backend = format.backend;
    // Before this process registers as a writer: the switch refuses while any writer is alive.
    // Only from the backend the store is on: a request for where it already is changes nothing.
    let request = launch.store_switch.as_deref().and_then(parse_store_switch_request);
    let mut last_switch = None;
    if let Some(request) = request.filter(|request| backend == from_backend(request.to)) {
        let outcome = desktop_sqlite_switch(store_dir, writer.as_ref(), &request, SwitchOptions::new(version)).await?;
        backend = recorded_store_backend(store_dir).unwrap_or(StoreBackend::File);
        last_switch = Some(outcome);
    }
    // Registered after the format check, then the backend is read again: a switch that finished in
    // between is seen in the marker, one still running in its announcement.
    let registration = hold_store_writer(store_dir, version, "orrery")?;
    if recorded_store_backend(store_dir).unwrap_or(StoreBackend::File) != backend {
        registration.release()?;
        return Err(OrreryError::new(
            ErrorCode::StoreFormat,
            format!("{store_dir} was switched to another metadata backend while Orrery was starting; start again."),
        )
        .with_details(json!({ "reason": "OTHER_BACKEND", "storeDir": store_dir })));
    }
    if let Some(switch) = &last_switch {
        say_switched(switch, logger);
    }
    Ok(StoreOpening {
        backend,
        read_only: false,
        status: Some(StoreStatus {
            last_switch,
            ..store_status(backend, writer.is_some() && !cfg!(windows))
        }),
        writer,
        registration: Some(registration),
    })
}

/// The backend a switch to `target` starts from.
fn from_backend(target: StoreStatusLastSwitchTo) -> StoreBackend {
    match target {
        StoreStatusLastSwitchTo::Sqlite => StoreBackend::File,
        StoreStatusLastSwitchTo::Files => StoreBackend::Sqlite,
    }
}

fn say_switched(switch: &StoreStatusLastSwitch, logger: &dyn Logger) {
    let to_sqlite = switch.to != Some(StoreStatusLastSwitchTo::Files);
    match switch.status {
        StoreStatusLastSwitchStatus::Current => {}
        StoreStatusLastSwitchStatus::Switched => logger.info(
            if to_sqlite {
                "store switched to SQLite metadata"
            } else {
                "store switched back to files"
            },
            json!({}),
        ),
        StoreStatusLastSwitchStatus::Refused => {
            let stays = if to_sqlite {
                "store stays on files, not switched to SQLite"
            } else {
                "store stays on SQLite, not switched back to files"
            };
            let reason = switch.reason.as_deref().unwrap_or_default();
            let message = switch.message.as_deref().unwrap_or_default();
            logger.warn(&format!("{stays} ({reason}): {message}"), json!({}));
        }
    }
}

/// Only the app's own workspace, whose writer fence this process holds, may be switched in place, and
/// never on Windows (#947): to SQLite while it is on files, back to files while it is on SQLite.
fn store_status(backend: StoreBackend, switchable: bool) -> StoreStatus {
    use StoreStatusFilesSwitch as ToFiles;
    use StoreStatusSqliteSwitch as ToSqlite;
    let (backend, to_sqlite, to_files) = match backend {
        StoreBackend::File if switchable => (StoreStatusBackend::File, ToSqlite::Available, ToFiles::Unavailable),
        StoreBackend::File => (StoreStatusBackend::File, ToSqlite::Unavailable, ToFiles::Unavailable),
        StoreBackend::Sqlite if switchable => (StoreStatusBackend::Sqlite, ToSqlite::Unavailable, ToFiles::Available),
        StoreBackend::Sqlite => (StoreStatusBackend::Sqlite, ToSqlite::Unavailable, ToFiles::Unavailable),
    };
    StoreStatus {
        files_switch: Some(to_files),
        ..StoreStatus::new(backend, to_sqlite)
    }
}
