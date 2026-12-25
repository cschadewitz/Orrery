//! Optional authoring dispatch uses existing config authority and generation availability.

use std::rc::Rc;

use orrery_auth::method::{ConfigurationAccess, Method, MethodContext, MethodTable};
use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_protocol::generated::templates::Identity;
use orrery_protocol::{
    TEMPLATE_METHOD_CONTRACTS, TemplateAssignmentParams, TemplateCreateParams, TemplateDeleteParams,
    TemplateHistoryParams, TemplatePreviewParams, TemplatePublicationParams, TemplateReadParams, TemplateRenameParams,
    TemplateSaveParams, TemplateSourceCandidate, TemplateVariantParams,
};
use orrery_schema::Schema;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::{Check, ConfigModel, TemplateAuthoringService};

/// What the authoring methods answer from. Without a workspace identity, or without configuration
/// generations, every one of them says so.
pub(crate) struct Authoring {
    pub config: Option<Rc<ConfigModel>>,
    pub identity: Option<Identity>,
}

/// The call's own authority as a check: `configurationAuthority(false)` or `(true)`.
///
/// Explicit legacy loopback transport is owner-authorized; authenticated calls always receive the guard's seam.
pub(crate) fn authority(ctx: &MethodContext, access: ConfigurationAccess) -> Check {
    let authority = ctx.configuration_authority.clone();
    Rc::new(move || match &authority {
        Some(authority) => authority(access),
        None => Box::pin(async { Ok(()) }),
    })
}

struct Service {
    model: Rc<TemplateAuthoringService>,
    target: Identity,
    read: Check,
    write: Check,
}

impl Authoring {
    fn service(&self, ctx: &MethodContext) -> Result<Service> {
        match (&self.config, &self.identity) {
            (Some(config), Some(identity)) if config.can_apply() => Ok(Service {
                model: config.templates.clone(),
                target: identity.clone(),
                read: authority(ctx, ConfigurationAccess::READ),
                write: authority(ctx, ConfigurationAccess::WRITE),
            }),
            _ => Err(OrreryError::new(
                ErrorCode::NotSupported,
                "Template authoring requires a workspace identity and configuration generations.",
            )),
        }
    }
}

fn check_target(a: &Identity, b: &Identity) -> Result<()> {
    if a.workspace_id != b.workspace_id || a.instance_id != b.instance_id {
        return Err(OrreryError::new(ErrorCode::ConfigStale, "Template target changed."));
    }
    Ok(())
}

pub fn template_methods(config: Option<Rc<ConfigModel>>, identity: Option<Identity>, writable: bool) -> MethodTable {
    let authoring = Rc::new(Authoring { config, identity });
    let mut table = MethodTable::new();
    {
        let mut add = Adder {
            table: &mut table,
            authoring: &authoring,
        };
        add.method("templates.get", |s: Service, _params: TemplateReadParams| async move {
            s.model.read(s.target, s.read).await
        });
        add.method(
            "templates.history",
            |s: Service, params: TemplateHistoryParams| async move {
                check_target(&params.target, &s.target)?;
                s.model.history(params.key, s.target, s.read).await
            },
        );
        add.method(
            "templates.validate",
            |s: Service, candidate: TemplateSourceCandidate| async move {
                check_target(&candidate.target, &s.target)?;
                s.model.validate(candidate, s.read).await
            },
        );
        add.method(
            "templates.preview",
            |s: Service, params: TemplatePreviewParams| async move {
                check_target(&params.target, &s.target)?;
                if let Some(candidate) = &params.candidate {
                    check_target(&candidate.target, &s.target)?;
                }
                s.model.preview(params, s.read).await
            },
        );
        if writable {
            add.method(
                "templates.variant",
                |s: Service, params: TemplateVariantParams| async move {
                    check_target(&params.target, &s.target)?;
                    s.model.variant(params, s.write).await
                },
            );
            add.method(
                "templates.create",
                |s: Service, params: TemplateCreateParams| async move {
                    check_target(&params.target, &s.target)?;
                    s.model.create(params, s.write).await
                },
            );
            add.method("templates.save", |s: Service, params: TemplateSaveParams| async move {
                check_target(&params.candidate.target, &s.target)?;
                s.model.save(params.candidate, params.candidate_revision, s.write).await
            });
            add.method(
                "templates.assign",
                |s: Service, params: TemplateAssignmentParams| async move {
                    check_target(&params.target, &s.target)?;
                    s.model.assign(params, s.write).await
                },
            );
            add.method(
                "templates.delete",
                |s: Service, params: TemplateDeleteParams| async move {
                    check_target(&params.target, &s.target)?;
                    s.model.remove(params, s.write).await
                },
            );
            add.method(
                "templates.rename",
                |s: Service, params: TemplateRenameParams| async move {
                    check_target(&params.target, &s.target)?;
                    s.model.rename(params, s.write).await
                },
            );
            add.method(
                "templates.publish",
                |s: Service, params: TemplatePublicationParams| async move {
                    check_target(&params.target, &s.target)?;
                    s.model.publish(params, s.write).await
                },
            );
        }
    }
    table
}

/// The schema of a method's params.
fn params_of(name: &str) -> Schema {
    TEMPLATE_METHOD_CONTRACTS
        .get(&format!("{name}/params"))
        .expect("every method here is in the contracts")
}

struct Adder<'a> {
    table: &'a mut MethodTable,
    authoring: &'a Rc<Authoring>,
}

impl Adder<'_> {
    fn method<P, R, F, Fut>(&mut self, name: &str, handle: F)
    where
        P: DeserializeOwned + 'static,
        R: Serialize + 'static,
        F: Fn(Service, P) -> Fut + 'static,
        Fut: Future<Output = Result<R>> + 'static,
    {
        let (authoring, handle) = (self.authoring.clone(), Rc::new(handle));
        let method = Method::new(&params_of(name), move |params: P, ctx| {
            let (service, handle) = (authoring.service(&ctx), handle.clone());
            async move { handle(service?, params).await }
        });
        self.table.insert(name.to_owned(), method);
    }
}
