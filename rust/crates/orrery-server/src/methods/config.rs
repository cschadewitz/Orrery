//! The configuration methods, which turn on a `ConfigModel`: a daemon serving a store outside a
//! workspace has not got one. `config.get` needs only that; a write needs the control model too, so
//! it is absent from a `--read-only` daemon exactly like the other writes.

use std::rc::Rc;

use orrery_auth::method::ConfigurationAccess;
use orrery_auth::{MethodContext, MethodTable};
use orrery_config::{Check, ConfigModel, template_methods, workflow_draft_methods};
use orrery_protocol::generated::config::{CONFIG_APPLY_PARAMS_SCHEMA, ConfigGetParams};
use orrery_protocol::generated::templates::Identity;

use super::{MethodSources, row};
use crate::generated::methods::{CONFIG_CONTROL_METHODS, CONFIG_METHODS};

/// The guard's current authority over the workspace, as a check the model asks again after its reads
/// and under the writer's lock. `None` without a guard.
fn authority(ctx: &MethodContext, access: ConfigurationAccess) -> Option<Check> {
    let authority = ctx.configuration_authority.clone()?;
    Some(Rc::new(move || authority(access)))
}

/// A change to judged rules is standing policy (#701).
const GRANT: ConfigurationAccess = ConfigurationAccess {
    write: true,
    read: true,
    grant: true,
};

/// `config.apply` answers no document, so it needs no `config.read`.
const APPLY: ConfigurationAccess = ConfigurationAccess {
    write: true,
    read: false,
    grant: false,
};

/// The rows of a daemon with this configuration model, in the table's order.
pub fn add(table: &mut MethodTable, model: &Rc<ConfigModel>, sources: &MethodSources) {
    // It redacts nothing: `config.text` is the bytes of `orrery.config.yaml`, ssh hosts, command lines
    // and environment names included. A form that edits a file has to show the file, and a redacted text
    // written back would destroy what it hid. This read requires current config.read authority.
    row!(table, in CONFIG_METHODS, model, "config.get", |config, ConfigGetParams { flat_schema }, ctx| {
        let read = authority(&ctx, ConfigurationAccess::READ);
        config.get(read, flat_schema != Some(false)).await
    });
    if model.can_apply()
        && let Some(identity) = &sources.identity
    {
        let identity = Identity {
            workspace_id: identity.workspace_id.clone(),
            instance_id: identity.instance_id.clone(),
        };
        let writable = sources.control.is_some();
        table.extend(template_methods(Some(model.clone()), Some(identity.clone()), writable));
        let control = sources.control.clone().map(|control| control as _);
        let runs = sources.reads.clone().map(|reads| reads as _);
        table.extend(workflow_draft_methods(
            Some(model.clone()),
            Some(identity),
            control,
            runs,
        ));
    }
    // Reading the configuration is a read; writing it is a write, and a read-only daemon has no
    // `control`. Two facts, one `if`, so the two can never drift apart.
    if sources.control.is_none() {
        return;
    }
    row!(table, in CONFIG_CONTROL_METHODS,
        model,
        "config.set",
        |config, params, ctx| {
            let write = authority(&ctx, ConfigurationAccess::WRITE);
            config.set(params, write, authority(&ctx, GRANT)).await
        }
    );
    // A write of standing policy, so it needs `permissions.grant` and `config.write`, and
    // `config.read` because its answer describes the sidecar (whether an equal rule is on file, its
    // place and its end); all three are rechecked under the sidecar's lock.
    row!(table, in CONFIG_CONTROL_METHODS,
        model,
        "permissions.saveJudgedRule",
        |config, params, ctx| config.save_judged_rule(params, authority(&ctx, GRANT)).await
    );
    if model.can_apply() {
        row!(
            table,
            with & CONFIG_APPLY_PARAMS_SCHEMA,
            model,
            "config.apply",
            |config, params, ctx| config.apply(params, authority(&ctx, APPLY)).await
        );
    }
}
