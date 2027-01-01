//! The app relay's credential (#1903, part 2; protocol 2.90, incubating flag `coordinator`), on the
//! app's bundled daemon: `coordinator.relay.credential`, with which the desktop app obtains, with its
//! own credential, the `coordinator` preset credential its relay carries for a remote coordinator, and
//! revokes it when the relay ends. coordinator-relay.ts in the protocol has the wire.
//!
//! A remote coordinator's daemon accepts a relay only when every session through it finds exactly the
//! `coordinator` preset's reads for `coordinator-<its own workspace id>` (`coordinator_handshake`), so
//! this issues exactly that and nothing else:
//!
//! - The principal is `coordinator-<coordinator>` and the preset is `coordinator`: no other principal,
//!   preset, permission, scope, secret or capability can be asked for. A coordinator that names this
//!   daemon's own workspace is refused: a daemon is never its own linked daemon.
//! - The issuer may confer authority and holds everything it hands out: `permissions.grant`,
//!   `config.write` and `coordinator.use` (the guard checks those first), an unrestricted scope, and
//!   every read the preset grants. Checked from the credential as the file holds it before
//!   anything happens, and again inside the issuing transaction, so an issuer revoked or narrowed while
//!   the issue waited for the lock issues nothing.
//! - Short-lived: it ends within `COORDINATOR_RELAY_CREDENTIAL_TTL_MS`, and never after the issuer's
//!   own credential. Its label names it as a relay credential and names the issuer.
//! - `{ revoke }` revokes only a credential this method issued for the same issuer (by its label and
//!   principal), so it cannot be used to revoke anything else; anything else answers `revoked: false`.
//!
//! The token is answered once, to the issuer, and kept nowhere here; the app holds it in its main
//! process only. Never on a `--read-only` daemon.

use std::rc::Rc;

use orrery_auth::credentials::{CredentialCheck, CredentialStore, IssueOptions};
use orrery_auth::errors::{auth_forbidden, auth_invalid, auth_required};
use orrery_auth::principal::{Permission, PresetName, holds, is_unrestricted};
use orrery_base::{Clock, ErrorCode, OrreryError, Result};
use orrery_js::{date, string};
use orrery_protocol::{
    COORDINATOR_RELAY_CREDENTIAL_LABEL, COORDINATOR_RELAY_CREDENTIAL_TTL_MS, CoordinatorRelayCredentialParams,
    CoordinatorRelayCredentialResult, CoordinatorRelayCredentialResultIssued,
    CoordinatorRelayCredentialResultIssuedIssued, CoordinatorRelayCredentialResultRevoked,
};

/// What the method needs: the credentials file, this daemon's workspace and a clock.
#[derive(Clone)]
pub struct RelayCredentialSource {
    pub credentials: Rc<CredentialStore>,
    /// This daemon's workspace id, which no relay credential may name.
    pub workspace_id: String,
    pub clock: Rc<dyn Clock>,
}

/// The issuer of a call, as the guard bound it. Only a credential may issue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayCredentialIssuer {
    pub principal_id: String,
    pub credential_id: Option<String>,
}

/// The grants an issuer must hold beyond the preset's own.
const ISSUER_PERMISSIONS: &[Permission] = &[
    Permission::PermissionsGrant,
    Permission::ConfigWrite,
    Permission::CoordinatorUse,
];

/// What a relay credential grants: exactly the `coordinator` preset's reads, as enrollment asks of a
/// dialled daemon. Named, not left to the preset, which with peer collaboration on also grants
/// `peers.participate`: that reaches no peer method from another daemon, and the remote refuses a
/// credential that holds anything beyond the reads (#1902).
fn relay_permissions() -> Vec<Permission> {
    PresetName::Coordinator.permissions()
}

/// The label of a relay credential `issuer` issued: the only kind it may revoke.
pub fn relay_credential_label(issuer: &str) -> String {
    string::slice(
        &format!("{COORDINATOR_RELAY_CREDENTIAL_LABEL} for {issuer}"),
        0,
        Some(200),
    )
}

/// Whether `issuer` may issue a relay credential now, from `current` (the file as read, or as the
/// issuing transaction holds it): its credential still good and still its own, an unrestricted scope,
/// and every grant above. Answers the issuer's own end, if it has one. Fails with `AUTH_INVALID` or
/// `AUTH_FORBIDDEN`.
pub fn relay_credential_issuer(
    current: impl Fn(&str) -> CredentialCheck,
    issuer: &RelayCredentialIssuer,
) -> Result<Option<i64>> {
    let Some(credential_id) = issuer.credential_id.as_deref().filter(|id| !id.is_empty()) else {
        return Err(auth_required());
    };
    let principal = current(credential_id).map_err(|_| auth_invalid())?;
    if principal.id != issuer.principal_id {
        return Err(auth_forbidden());
    }
    if !is_unrestricted(&principal.scope)
        || ISSUER_PERMISSIONS
            .iter()
            .chain(&relay_permissions())
            .any(|permission| !holds(&principal, *permission))
    {
        return Err(auth_forbidden());
    }
    Ok(principal.expires_at.as_deref().and_then(date::parse))
}

/// `coordinator.relay.credential`: issue one relay credential, or revoke one this issuer was issued.
pub async fn relay_credential(
    source: &RelayCredentialSource,
    params: &CoordinatorRelayCredentialParams,
    issuer: &RelayCredentialIssuer,
) -> Result<CoordinatorRelayCredentialResult> {
    let credentials = &source.credentials;
    relay_credential_issuer(|id| credentials.current(id), issuer)?;
    let label = relay_credential_label(&issuer.principal_id);
    let params = match params {
        CoordinatorRelayCredentialParams::Revoke(params) => {
            let record = credentials.list().into_iter().find(|credential| {
                credential.id == params.revoke
                    && credential.label.as_ref() == Some(&label)
                    && credential.principal.starts_with("coordinator-")
            });
            let revoked = match record {
                Some(record) => credentials.revoke(&record.id).await?,
                None => false,
            };
            return Ok(CoordinatorRelayCredentialResultRevoked { revoked }.into());
        }
        CoordinatorRelayCredentialParams::Coordinator(params) => params,
    };
    let coordinator = params.coordinator.to_lowercase();
    if coordinator == source.workspace_id.to_lowercase() {
        return Err(OrreryError::new(
            ErrorCode::CoordinatorInvalid,
            "a relay credential names another daemon's workspace, not this one",
        ));
    }
    let end = source.clock.now() + COORDINATOR_RELAY_CREDENTIAL_TTL_MS;
    let options = IssueOptions {
        principal: format!("coordinator-{coordinator}"),
        preset: Some(PresetName::Coordinator),
        permissions: Some(relay_permissions()),
        label: Some(label),
        expires_at: Some(end),
        ..IssueOptions::default()
    };
    let issued = credentials
        // Again inside the transaction: the issuer as the reloaded file holds it, its end the latest.
        .issue_guarded(options, |held, options| {
            let issuer_end = relay_credential_issuer(|id| held.current(id), issuer)?;
            Ok(match issuer_end {
                Some(issuer_end) if issuer_end < end => IssueOptions {
                    expires_at: Some(issuer_end),
                    ..options
                },
                _ => options,
            })
        })
        .await?;
    Ok(CoordinatorRelayCredentialResultIssued {
        issued: CoordinatorRelayCredentialResultIssuedIssued {
            token: issued.token,
            credential_id: issued.credential.id,
            principal_id: issued.credential.principal,
            expires_at: issued
                .credential
                .expires_at
                .unwrap_or_else(|| orrery_base::iso_from_ms(end)),
        },
    }
    .into())
}
