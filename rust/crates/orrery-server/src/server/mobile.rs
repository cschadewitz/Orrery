//! Device pairing and the phone's side of this server (#472, #475, #476): the `mobile-companion` part of
//! `startDaemon`. The models are orrery-dashboard's.

use std::path::PathBuf;
use std::rc::Rc;

use orrery_auth::devices::DeviceRegistry;
use orrery_auth::principal::Permission;
use orrery_auth::resources::RunAccessKind;
use orrery_auth::{Authorizer, DaemonAuthOptions};
use orrery_base::{Clock, system_clock};
use orrery_core::features::feature_enabled;
use orrery_dashboard::devices_model::{DeviceRenewAuthority, DevicesModel, DevicesModelOptions};
use orrery_dashboard::mobile_commands::{
    MobileCommands, MobileCommandsOptions, OperatorMobileCommandOptions, device_command_principal,
    operator_mobile_command_handlers,
};
use orrery_dashboard::mobile_facade::{
    MobileDeviceAuthorityOptions, MobileFacade, MobileFacadeOptions, MobilePhoneGates, MobileRenew,
    OperatorMobileSourceOptions, mobile_device_authority, operator_mobile_source,
};
use orrery_dashboard::mobile_files::{MobileFileMethods, MobileFilesOptions};
use orrery_dashboard::mobile_outbox::{
    AllowsRun, AtBoundary, MOBILE_OUTBOX_FILE, MobileOutbox, MobileOutboxOptions, read_push_health,
};
use orrery_dashboard::push::{MobilePushRegistration, PushAddressBook, PushProvider};
use orrery_protocol::generated::operator_reads::{OperatorCollection, OperatorTarget};
use orrery_reads::operator_read_model::{EventCollections, operator_event_collections};

use super::operator_reads::OperatorSources;
use crate::methods::{Devices, MethodSources, Mobile};

/// Device pairing, inventory and revocation (#472): given only while the `mobile-companion` flag is on
/// (`serve` passes it only then), and served only by a token daemon that knows its workspace, since a
/// pairing is a credential bound to one.
pub struct DevicesSource {
    pub registry: Rc<DeviceRegistry>,
    /// The push address file an enrollment's entry is deleted from when it is revoked.
    pub push_file: Option<PathBuf>,
    /// The attention outbox's journal (#475). Default: `mobile-outbox.json` beside `push_file`.
    pub outbox_file: Option<PathBuf>,
    /// The push provider the attention outbox sends through (#475). Absent: phones can register an
    /// address, and nothing is sent.
    pub push: Option<DevicePush>,
}

pub struct DevicePush {
    pub provider: Rc<dyn PushProvider>,
    pub tick_ms: Option<i64>,
    pub clock: Rc<dyn Clock>,
    /// Test seam: where a pass may be stopped as a crash would stop it.
    pub boundary: Option<AtBoundary>,
}

impl DevicePush {
    pub fn new(provider: Rc<dyn PushProvider>) -> Self {
        DevicePush {
            provider,
            tick_ms: None,
            clock: system_clock(),
            boundary: None,
        }
    }
}

/// Puts the devices and the phone's reads in `sources`, and gives the attention outbox, which the caller
/// starts once the daemon is up.
pub(super) fn mount(
    devices: Option<DevicesSource>,
    operator: Option<&OperatorSources>,
    sources: &mut MethodSources,
    auth: &DaemonAuthOptions,
    authorizer: &Rc<Authorizer>,
) -> Option<Rc<MobileOutbox>> {
    let DevicesSource {
        registry,
        push_file,
        outbox_file,
        push,
    } = devices?;
    let identity = sources.identity.clone()?;
    let token = auth.token()?;
    let credentials = token.credentials.clone();
    // The read facade (#472) is there only when this daemon has what it reads: the operator read sources
    // with a lease store, and the read model behind `inputs.list`.
    let reading = operator.and_then(|operator| {
        let events = operator.events.clone();
        Some((operator, events, operator.leases.clone()?, sources.reads.clone()?))
    });
    // The mobile command surface (#476, protocol 2.124) is served only beside the read facade, with the
    // control model and #474's keyed operator commands it routes answer and cancel through.
    let commanding = reading.as_ref().and_then(|_| {
        let workspace_id = sources.submission_workspace_id.clone()?;
        Some((
            sources.control.clone()?,
            workspace_id,
            sources.operator_commands.clone()?,
        ))
    });
    let outbox_file = outbox_file.or_else(|| Some(push_file.as_ref()?.with_file_name(MOBILE_OUTBOX_FILE)));
    let model = Rc::new(DevicesModel::new(DevicesModelOptions {
        workspace_id: Some(identity.workspace_id.clone()),
        push_file: push_file.clone(),
        audit: token.audit.clone(),
        commands: commanding.is_some(),
        push_health: push_file
            .clone()
            .zip(outbox_file.clone())
            .map(|(push, outbox)| Rc::new(move || read_push_health(&push, &outbox)) as _),
        ..DevicesModelOptions::new(registry.clone(), credentials.clone())
    }));
    sources.devices = sources.callers.clone().map(|callers| Devices {
        model: model.clone(),
        callers,
    });

    let (operator, events, leases, reads) = reading?;
    // To read, never to act: a run that borrows its readers is visible, and nothing more.
    let allows_run: AllowsRun = {
        let authorizer = authorizer.clone();
        Rc::new(move |principal, run_id| {
            let (authorizer, principal, run_id) = (authorizer.clone(), principal.clone(), run_id.to_owned());
            Box::pin(async move { authorizer.runs.allows(&principal, &run_id, RunAccessKind::Read).await })
        })
    };
    let collections = operator_event_collections(EventCollections {
        events: events.clone(),
        leases: Some(leases),
        allows_run: allows_run.clone(),
        live: None,
    });
    let source = operator_mobile_source(OperatorMobileSourceOptions {
        target: OperatorTarget {
            workspace_id: identity.workspace_id.clone(),
            instance_id: identity.instance_id.clone(),
        },
        runs: collections.get(&OperatorCollection::Runs)?.clone(),
        events,
        access: authorizer.clone(),
        inputs: reads.clone(),
        artifacts: operator.artifacts.clone(),
    });
    let renew: MobileRenew = Rc::new(move |params, device| {
        let model = model.clone();
        Box::pin(async move {
            let device = DeviceRenewAuthority {
                credential_id: device.credential_id,
                enrollment_id: device.enrollment_id,
                recheck: device.recheck,
            };
            model.renew(&params, &device).await
        })
    });
    let commands_served = commanding.is_some();
    let commanding = commanding.filter(|(_, workspace_id, _)| !workspace_id.is_empty());
    // Whether a device may answer a phone gate of a run (#476, protocol 2.172): exactly what a
    // `mobile.commandPrepare` of an answer checks first, so an item never offers what its preparation
    // would refuse for who the device is.
    let answers_served = commanding.is_some();
    let phone_gates: MobilePhoneGates = {
        let authorizer = authorizer.clone();
        Rc::new(move |viewer, run_id| {
            let authorizer = authorizer.clone();
            Box::pin(async move {
                if !answers_served || viewer.confirm_key.as_ref().is_none_or(String::is_empty) {
                    return Ok(false);
                }
                let Ok(principal) = device_command_principal(&viewer, Permission::InputsAnswer) else {
                    return Ok(false);
                };
                let allowed = authorizer.runs.allows(&principal, &run_id, RunAccessKind::Act).await;
                Ok(allowed.unwrap_or(false))
            })
        })
    };
    // A run's files on a phone (#2548) need both flags.
    let files_served = feature_enabled("remote-files");
    let facade = Rc::new(MobileFacade::new(MobileFacadeOptions {
        // The feed needs somewhere to push to: the socket, which exists only with an event feed.
        watch: sources.source.is_some(),
        commands: commands_served,
        phone_gates: Some(phone_gates),
        renew: Some(renew),
        files: files_served.then(|| reads.clone() as _),
        ..MobileFacadeOptions::new(identity, source.clone(), authorizer.clone())
    }));
    let files = files_served.then(|| {
        let options = MobileFilesOptions::new(facade.clone(), reads.clone(), authorizer.clone());
        Rc::new(MobileFileMethods::new(options))
    });
    let commands = commanding.map(|(control, workspace_id, commands)| {
        Rc::new(MobileCommands::new(MobileCommandsOptions {
            facade: facade.clone(),
            registry: registry.clone(),
            workspace_id: workspace_id.clone(),
            // Each command acts as the device's own credential, with exactly the permission its kind needs
            // within that credential's scope (`device_command_principal`, the default): never another
            // credential of the person.
            handlers: operator_mobile_command_handlers(OperatorMobileCommandOptions {
                workspace_id,
                authorizer: authorizer.clone(),
                reads,
                control,
                commands,
            }),
            acting: None,
            audit: token.audit.clone(),
            clock: system_clock(),
        }))
    });
    let addresses = push_file.map(|file| Rc::new(PushAddressBook::new(file)));
    let clock = push.as_ref().map_or_else(system_clock, |push| push.clock.clone());
    let registration = |addresses: Rc<PushAddressBook>| Rc::new(MobilePushRegistration::new(addresses, clock));
    sources.mobile = Some(Mobile {
        facade,
        commands,
        files,
        authority: mobile_device_authority(MobileDeviceAuthorityOptions::new(credentials.clone(), registry.clone())),
        push: addresses.clone().map(registration),
    });

    // The attention outbox (#475): only with a provider to send through. It reads what waits from the
    // same projections `mobile.attention` answers from.
    let push = push?;
    Some(MobileOutbox::new(MobileOutboxOptions {
        file: outbox_file?,
        registry,
        credentials,
        addresses: addresses?,
        provider: push.provider,
        attention: source.attention,
        allows_run,
        changes: sources.source.clone(),
        clock: push.clock,
        tick_ms: push.tick_ms,
        boundary: push.boundary,
        log: None,
    }))
}
