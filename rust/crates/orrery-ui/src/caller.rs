//! Who is making a `ui.*` call, as the daemon verified it (ADR 0016, "Authority").
//!
//! Everything here is read from the binding the guard made for the invocation: the principal the
//! transport authenticated, the credential it came through, the grants that credential holds now,
//! and the route the call arrived by. That binding lives where no request can reach it
//! (`bind_principal`), so nothing a caller sends decides any of this: no params name an author, a
//! surface, a route or a thread.
//!
//! Two authorities:
//! - `Owner`: the credential holds `ui.manage` and the call came from the person's own client
//!   (HTTP or a socket). What such a call saves is the person's, and it may keep, switch, pin,
//!   rename and delete.
//! - `Proposer`: every other caller: a credential without `ui.manage`, or any call through the
//!   coordinator's gateway, whatever its narrowed principal holds. What it saves is recorded as an
//!   agent's, and the view service refuses it everything but a save.
//!
//! And the route a proposer's call arrived by (#1973), again from the binding alone:
//! - `Credential`: over HTTP or a socket, on a credential that may not manage.
//! - `Coordinator`: through the daemon's own coordinator gateway, with the thread whose hosted
//!   session made the call (`RequestMeta.coordinator`, which only the gateway sets). This is the
//!   one way a view comes to belong to a thread. A save made for an approved coordinator action, or
//!   one its approval covers (#1974), also names that action (`action_id`).

use orrery_auth::audit::AuditTransport;
use orrery_auth::errors::auth_required;
use orrery_auth::guard::principal_of;
use orrery_auth::method::MethodContext;
use orrery_auth::principal::{Permission, holds};
use orrery_base::Result;
use orrery_model::MutationActor;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiAuthority {
    Owner,
    Proposer,
}

/// The route the daemon verified a proposer's call arrived by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiCallerVia {
    Credential,
    Coordinator {
        thread_id: Option<String>,
        action_id: Option<String>,
    },
}

impl UiCallerVia {
    /// The route's name on the wire and in a view's journal (`UI_VIEW_ROUTES`).
    pub fn route(&self) -> &'static str {
        match self {
            UiCallerVia::Credential => "credential",
            UiCallerVia::Coordinator { .. } => "coordinator",
        }
    }
}

/// One verified caller of a `ui.*` method, for the length of that call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiCaller {
    /// The principal a view must belong to, and the credential the call was authenticated with.
    pub actor: MutationActor,
    pub authority: UiAuthority,
    /// For a proposer: the route the daemon verified, and for the coordinator's gateway the thread.
    /// An owner's call has none. Recorded with the revision as `author.via`.
    pub via: Option<UiCallerVia>,
}

/// The caller behind an invocation. Fails with `AUTH_REQUIRED` when the guard bound no principal.
pub fn ui_caller(invocation: &MethodContext) -> Result<UiCaller> {
    let bound = principal_of(invocation).ok_or_else(auth_required)?;
    let (principal, meta) = (&bound.principal, &bound.meta);
    // The coordinator's gateway is never the person, whatever its narrowed principal holds.
    let coordinator = meta.transport == AuditTransport::Coordinator;
    let owner = !coordinator && holds(principal, Permission::UiManage);
    Ok(UiCaller {
        actor: MutationActor {
            principal_id: principal.id.clone(),
            credential_id: principal.credential_id.clone().filter(|id| !id.is_empty()),
            via: None,
        },
        authority: if owner {
            UiAuthority::Owner
        } else {
            UiAuthority::Proposer
        },
        via: if owner {
            None
        } else if coordinator {
            let call = meta.coordinator.as_ref();
            Some(UiCallerVia::Coordinator {
                thread_id: call.map(|call| call.thread_id.clone()),
                action_id: call.and_then(|call| call.action_id.clone()),
            })
        } else {
            Some(UiCallerVia::Credential)
        },
    })
}
