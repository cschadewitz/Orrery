//! packages/daemon/src/dashboard/owner.ts
//!
//! The owner's dashboard methods (#2017, protocol 2.98): `dashboard.status`,
//! `dashboard.sessions.list` and `dashboard.sessions.revoke`.
//!
//! They are ordinary guarded methods of the daemon's table: `OPERATIONS` puts the first two under
//! `config.read` and the revoke under `config.write`, audited as a mutation, so a `viewer` or
//! `dashboard` credential cannot call any of them. They are not in the browser allowlist
//! (`methods.rs`), so a browser session cannot call them whatever its credential holds. The revoke
//! is installed only on a daemon that writes (not `--read-only`), like every other write.
//!
//! Approve-in-app sign-in (#2018, protocol 2.99) adds `dashboard.signin.pending` (`config.read`),
//! `dashboard.signin.deny` (`config.write`, audited) and `dashboard.signin.approve`
//! (`permissions.grant` and `config.write`, audited), over the table of waiting browsers
//! (`signin.rs`). All three exist only where the daemon writes, because an approval issues a
//! credential; none is in the browser allowlist.
//!
//! An approval hands authority to a browser, so it is not an ordinary configuration write:
//! [`sign_in_issuer`] decides who may make one, from the approver's credential as the file holds it
//! now, before the code is looked at and again inside the transaction that mints the credential,
//! under the credentials lock after the file is reloaded.
//!
//! What they show of a session is its public id (`DashboardSession::id`), never the cookie or its
//! hash: the table keys sessions by the hash, and the public id is drawn apart from both.

#[cfg(test)]
#[path = "owner_test.rs"]
mod tests;

use std::future::ready;
use std::rc::Rc;

use orrery_auth::audit::AuditTransport;
use orrery_auth::credentials::{CredentialCheck, CredentialStore, IssueOptions};
use orrery_auth::errors::{auth_forbidden, auth_invalid, auth_required};
use orrery_auth::guard::{Authorizer, RequestMeta, principal_of};
use orrery_auth::principal::{Permission, PresetName, holds, is_unrestricted};
use orrery_auth::{Method, MethodContext, MethodTable};
use orrery_base::{Clock, Result, iso_from_ms};
use orrery_js::{buffer, date, string};
use orrery_protocol::errors::{ProtocolFault, ProtocolOnlyErrorCode};
use orrery_protocol::*;
use orrery_schema::Schema;
use orrery_sys::crypto;
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::hub::FleetMember;
use super::options::{DASHBOARD_LISTENERS, DashboardListener, DashboardMount};
use super::routes::{DashboardRuntime, session_closed};
use super::sessions::DashboardSession;
use super::signin::DashboardSignIns;

/// The local network listener (#2015): its URL and its certificate's fingerprint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanAddress {
    pub url: String,
    pub fingerprint: String,
}

/// What the owner methods read of the daemon they run in.
pub struct DashboardOwnerSource {
    /// The mounted dashboard; `None` when no listener carries it.
    pub mount: Option<Rc<DashboardMount>>,
    /// The live session table, event streams and waiting sign-in requests, where a listener carries the
    /// dashboard.
    pub runtime: Rc<dyn Fn() -> Option<Rc<DashboardRuntime>>>,
    /// The main listener's URL (`http://127.0.0.1:6722`) once it listens.
    pub main_url: Rc<dyn Fn() -> Option<String>>,
    /// The local network listener's address once it listens.
    pub lan: Rc<dyn Fn() -> Option<LanAddress>>,
    /// A hub's members as it last read them; absent on a standalone daemon.
    pub members: Option<Rc<dyn Fn() -> Vec<FleetMember>>>,
    pub credentials: Rc<CredentialStore>,
    pub authorizer: Rc<Authorizer>,
    /// The most sessions the daemon holds.
    pub max_sessions: i64,
    /// The clock an approval's credential expiry is measured on.
    pub clock: Rc<dyn Clock>,
}

/// The meta a session's own audit record carries: its listener's transport and its client.
fn session_meta(session: &DashboardSession) -> RequestMeta {
    RequestMeta {
        remote: session.remote.clone(),
        ..RequestMeta::of(AuditTransport::Dashboard)
    }
}

impl DashboardOwnerSource {
    /// Each listener that carries the dashboard, in a fixed order, with where to open it.
    fn listeners(&self) -> Vec<DashboardStatusListener> {
        let Some(mount) = &self.mount else { return vec![] };
        let address = |name: DashboardListener| -> Option<DashboardStatusListener> {
            let origin = match name {
                DashboardListener::Lan => {
                    let LanAddress { url, fingerprint } = (self.lan)()?;
                    let mut listener = DashboardStatusListener::new(name, url);
                    listener.fingerprint = Some(fingerprint);
                    return Some(listener);
                }
                DashboardListener::Main => (self.main_url)(),
                DashboardListener::TailnetIngress => mount.ingress_origin.clone(),
            };
            let origin = origin.filter(|origin| !origin.is_empty())?;
            let origin = origin.strip_suffix('/').unwrap_or(&origin);
            Some(DashboardStatusListener::new(name, format!("{origin}/dashboard/")))
        };
        let carrying = DASHBOARD_LISTENERS.into_iter().filter(|name| mount.carries(*name));
        carrying.filter_map(address).collect()
    }

    /// The live sessions, each with its credential read again now, and its open streams. A session whose
    /// credential was revoked, expired or is gone ends here, with its `session.closed` record, as on its
    /// next request, so the owner never sees a session that could not make one.
    fn live_sessions(&self) -> Vec<(Rc<DashboardSession>, usize)> {
        let Some(held) = (self.runtime)() else { return vec![] };
        let mut live = Vec::new();
        for session in held.sessions.list() {
            if let Err(lapsed) = self.credentials.current(&session.credential_id) {
                self.end(&held, &session, &format!("credential-{}", lapsed.reason.as_str()));
                continue;
            }
            let streams = held.streams.as_ref().map_or(0, |streams| streams.count(&session));
            live.push((session, streams));
        }
        live
    }

    /// End `session`: audit it and close its streams.
    fn end(&self, held: &DashboardRuntime, session: &Rc<DashboardSession>, why: &str) {
        held.sessions.revoke(&session.id);
        let meta = session_meta(session);
        session_closed(&self.authorizer, session, &meta, session.listener, why);
        if let Some(streams) = &held.streams {
            streams.end_session(session);
        }
    }

    fn sign_ins(&self) -> Option<Rc<DashboardSignIns>> {
        Some((self.runtime)()?.sign_in_requests.as_ref()?.table.clone())
    }
}

pub fn dashboard_status(source: &DashboardOwnerSource) -> DashboardStatusResult {
    let listeners = source.listeners();
    let member = |member: FleetMember| DashboardStatusMember {
        name: member.name.filter(|name| !name.is_empty()),
        reason: member.reason,
        last_heard_at: member.last_heard_at,
        ..DashboardStatusMember::new(member.id, member.link, member.state)
    };
    let members = source.members.as_ref().map(|members| members());
    DashboardStatusResult {
        served: !listeners.is_empty(),
        listeners,
        role: match members {
            Some(_) => DashboardStatusResultRole::Hub,
            None => DashboardStatusResultRole::Standalone,
        },
        sessions: DashboardStatusResultSessions {
            open: source.live_sessions().len() as i64,
            max: source.max_sessions,
        },
        members: members.unwrap_or_default().into_iter().map(member).collect(),
    }
}

pub fn dashboard_sessions_list(source: &DashboardOwnerSource) -> DashboardSessionsListResult {
    let live = source.live_sessions();
    let held = (source.runtime)();
    let row = |(session, streams): (Rc<DashboardSession>, usize)| {
        let idle_end = held.as_ref()?.sessions.idle_end(&session);
        Some(DashboardSessionRow {
            id: session.id.clone(),
            credential_id: session.credential_id.clone(),
            principal: session.principal.clone(),
            listener: session.listener,
            remote: session.remote.clone(),
            created_at: iso_from_ms(session.created_at),
            last_seen_at: iso_from_ms(session.last_used_at.get()),
            idle_expires_at: iso_from_ms(idle_end),
            expires_at: iso_from_ms(session.expires_at),
            streams: streams as i64,
        })
    };
    DashboardSessionsListResult {
        sessions: live.into_iter().filter_map(row).collect(),
    }
}

/// End the session `id` names: its next request is refused (the table no longer holds its cookie)
/// and its event streams end now. The credential is not touched. A read the session had in flight
/// is withheld, because the rpc route reads the session again before it answers.
pub fn dashboard_sessions_revoke(source: &DashboardOwnerSource, id: String) -> DashboardSessionsRevokeResult {
    let revoked = (source.runtime)().is_some_and(|held| {
        let session = held.sessions.list().into_iter().find(|session| session.id == id);
        if let Some(session) = &session {
            source.end(&held, session, "revoked");
        }
        session.is_some()
    });
    DashboardSessionsRevokeResult { id, revoked }
}

/// The waiting sign-in requests (#2018): code, listener, client address, times.
pub fn dashboard_sign_in_pending(source: &DashboardOwnerSource) -> DashboardSignInPendingResult {
    let waiting = source.sign_ins().map(|table| table.waiting()).unwrap_or_default();
    let shown = waiting.into_iter().map(|request| DashboardSignInRequest {
        code: format_sign_in_code(&request.code),
        listener: request.listener,
        remote: request.remote.clone(),
        created_at: iso_from_ms(request.created_at),
        expires_at: iso_from_ms(request.expires_at),
    });
    DashboardSignInPendingResult {
        requests: shown.collect(),
    }
}

/// A principal that names one browser: its listener and 48 random bits. Never the code.
fn browser_principal(listener: DashboardListener) -> String {
    let drawn = buffer::to_base64url(&crypto::random_bytes::<6>());
    let drawn = drawn.replace(|letter: char| !letter.is_ascii_alphanumeric(), "x");
    format!("browser-{listener}-{drawn}")
}

/// Who is approving: the principal and the credential the call was authenticated with.
#[derive(Clone, Debug)]
pub struct SignInApprover {
    pub principal_id: String,
    pub credential_id: String,
}

/// The grant an approval needs beyond `config.write`: `permissions.grant`, the grant that already
/// confers standing authority (an `always` answer, a saved judged rule) and that only the owner
/// preset holds. A credential issued with `--permission config.read --permission config.write`
/// (the zero-touch setup's) or from any bounded preset lacks it.
pub const DASHBOARD_SIGNIN_ISSUER_PERMISSION: Permission = Permission::PermissionsGrant;

/// Whether `approver` may issue a `preset` credential now, read from its credential as `current`
/// answers for it at this moment (so one revoked, expired or narrowed since the call began is refused),
/// and the end the issued credential may not outlive, if it has one. `current` is the store's, or that of
/// the records an issuing transaction reloaded under the lock (`CredentialStore::issue_guarded`). The rule:
///
/// - it holds `permissions.grant` and `config.write`;
/// - its scope is unrestricted (no workflow, run or plan restriction), since every preset an
///   approval issues is workspace-wide;
/// - it holds every permission the issued preset grants: an approval never hands out a grant the
///   approver lacks;
/// - the issued credential ends no later than the approver's own.
///
/// Fails with `AUTH_INVALID` when the credential no longer authenticates and `AUTH_FORBIDDEN` when it
/// does not meet the rule.
pub fn sign_in_issuer(
    current: impl FnOnce(&str) -> CredentialCheck,
    approver: &SignInApprover,
    preset: PresetName,
) -> Result<Option<i64>> {
    let principal = current(&approver.credential_id).map_err(|_| auth_invalid())?;
    if principal.id != approver.principal_id || principal.credential_id.as_ref() != Some(&approver.credential_id) {
        return Err(auth_forbidden());
    }
    let mut needed = vec![DASHBOARD_SIGNIN_ISSUER_PERMISSION, Permission::ConfigWrite];
    needed.extend(preset.permissions());
    if !is_unrestricted(&principal.scope) || needed.iter().any(|permission| !holds(&principal, *permission)) {
        return Err(auth_forbidden());
    }
    Ok(principal.expires_at.as_deref().and_then(date::parse))
}

/// The approver of a call, as the guard bound it. Only a credential may approve.
fn approver_of(ctx: &MethodContext) -> Result<SignInApprover> {
    let bound = principal_of(ctx).ok_or_else(auth_required)?;
    let credential_id = bound.principal.credential_id.clone().filter(|id| !id.is_empty());
    Ok(SignInApprover {
        principal_id: bound.principal.id.clone(),
        credential_id: credential_id.ok_or_else(auth_required)?,
    })
}

/// Approve the waiting request `code` names (#2018): issue a fresh read-only credential for a
/// principal that names the browser, discard its token at once, and bind the credential to the
/// request, which the browser holding its pre-session cookie claims as a session. The answer and
/// the audit record carry the credential id only.
///
/// `approver` must meet [`sign_in_issuer`] before the code is looked at (so a refused approver touches
/// no request and learns nothing of the codes) and again inside the issuing transaction, after it
/// has the credentials lock and has reloaded the file and before anything is written, where the
/// issued expiry is also clamped to the approver's: an approver revoked, narrowed or shortened
/// while the issue waited for the lock is judged as it is then. Refused there, nothing is written
/// and the request waits again.
pub async fn dashboard_sign_in_approve(
    source: &DashboardOwnerSource,
    params: DashboardSignInApproveParams,
    approver: SignInApprover,
) -> Result<DashboardSignInApproveResult> {
    let not_approved = || DashboardSignInApproveResultNotApproved {}.into();
    let now = source.clock.now();
    // The end is checked before the code, so a mistyped date is not a wrong answer.
    let expires_at = match params.expires_at.as_deref().map(date::parse) {
        None => now + DASHBOARD_SIGNIN_CREDENTIAL_TTL_MS,
        Some(Some(end)) if end > now + 60_000 && end <= now + DASHBOARD_SIGNIN_CREDENTIAL_MAX_TTL_MS => end,
        Some(_) => {
            return Err(ProtocolFault::new(
                ProtocolOnlyErrorCode::ProtocolMessage,
                "expiresAt must be at least a minute and at most 30 days away",
            )
            .into());
        }
    };
    let preset = params.preset.unwrap_or(DashboardSignInPreset::Dashboard);
    let from = match preset {
        DashboardSignInPreset::Dashboard => PresetName::Dashboard,
        DashboardSignInPreset::Viewer => PresetName::Viewer,
    };
    sign_in_issuer(|id| source.credentials.current(id), &approver, from)?;
    let Some(table) = source.sign_ins() else {
        return Ok(not_approved());
    };
    let Some(request) = table.answer(&params.code, true) else {
        return Ok(not_approved());
    };
    let principal = browser_principal(request.listener);
    let at = request
        .remote
        .as_ref()
        .map(|remote| format!(" from {remote}"))
        .unwrap_or_default();
    let label = format!("dashboard sign-in approved for a browser on {}{at}", request.listener);
    let issue = IssueOptions {
        principal: principal.clone(),
        label: Some(string::slice(&label, 0, Some(200))),
        preset: Some(from),
        expires_at: Some(expires_at),
        ..IssueOptions::default()
    };
    // Rechecked in the issuing transaction, after the code matched: the approver's credential as the
    // reloaded file holds it, and the issued end no later than its own.
    let issued = source.credentials.issue_guarded(issue, |held, mut options| {
        let approver_end = sign_in_issuer(|id| held.current(id), &approver, from)?;
        if let Some(end) = approver_end.filter(|end| *end < expires_at) {
            options.expires_at = Some(end);
        }
        Ok(options)
    });
    // The token is dropped here: nothing holds it after this statement.
    let credential = match issued.await {
        Ok(issued) => issued.credential,
        Err(error) => {
            table.failed(&request);
            return Err(error);
        }
    };
    if !table.approved(&request, &credential.id) {
        // The request ended while the credential was issued: nothing may hold it.
        source.credentials.revoke(&credential.id).await?;
        return Ok(not_approved());
    }
    let approved = DashboardSignInApproveResultApproved {
        credential_id: credential.id,
        principal,
        preset,
        expires_at: credential.expires_at.unwrap_or_else(|| iso_from_ms(expires_at)),
    };
    Ok(approved.into())
}

/// Deny the waiting request `code` names (#2018): its browser's next wait is refused.
pub fn dashboard_sign_in_deny(source: &DashboardOwnerSource, code: &str) -> DashboardSignInDenyResult {
    let denied = source
        .sign_ins()
        .is_some_and(|table| table.answer(code, false).is_some());
    DashboardSignInDenyResult { denied }
}

/// A method that answers from the daemon's own memory, at once.
fn reads<P, R>(
    source: &Rc<DashboardOwnerSource>,
    params: &Schema,
    handle: impl Fn(&DashboardOwnerSource, P) -> R + 'static,
) -> Method
where
    P: DeserializeOwned + 'static,
    R: Serialize + 'static,
{
    let source = source.clone();
    Method::new(params, move |params: P, _| ready(Ok(handle(&source, params))))
}

/// The three methods over `source`; the revoke only where the daemon writes.
pub fn dashboard_owner_methods(source: &Rc<DashboardOwnerSource>, writes: bool) -> MethodTable {
    let mut table = MethodTable::new();
    let mut add = |name: &str, method| {
        table.insert(name.to_owned(), method);
    };
    add(
        DASHBOARD_STATUS_METHOD,
        reads(
            source,
            &DASHBOARD_STATUS_PARAMS_SCHEMA,
            |source, _: DashboardStatusParams| dashboard_status(source),
        ),
    );
    add(
        DASHBOARD_SESSIONS_LIST_METHOD,
        reads(
            source,
            &DASHBOARD_SESSIONS_LIST_PARAMS_SCHEMA,
            |source, _: DashboardSessionsListParams| dashboard_sessions_list(source),
        ),
    );
    if !writes {
        return table;
    }
    add(
        DASHBOARD_SESSIONS_REVOKE_METHOD,
        reads(
            source,
            &DASHBOARD_SESSIONS_REVOKE_PARAMS_SCHEMA,
            |source, params: DashboardSessionsRevokeParams| dashboard_sessions_revoke(source, params.id),
        ),
    );
    // Approve-in-app sign-in (#2018): an approval issues a credential, so all three exist only where
    // the daemon writes.
    add(
        DASHBOARD_SIGNIN_PENDING_METHOD,
        reads(
            source,
            &DASHBOARD_SIGN_IN_PENDING_PARAMS_SCHEMA,
            |source, _: DashboardSignInPendingParams| dashboard_sign_in_pending(source),
        ),
    );
    let approves = source.clone();
    add(
        DASHBOARD_SIGNIN_APPROVE_METHOD,
        Method::new(
            &DASHBOARD_SIGN_IN_APPROVE_PARAMS_SCHEMA,
            move |params: DashboardSignInApproveParams, ctx| {
                let source = approves.clone();
                async move { dashboard_sign_in_approve(&source, params, approver_of(&ctx)?).await }
            },
        ),
    );
    add(
        DASHBOARD_SIGNIN_DENY_METHOD,
        reads(
            source,
            &DASHBOARD_SIGN_IN_DENY_PARAMS_SCHEMA,
            |source, params: DashboardSignInDenyParams| dashboard_sign_in_deny(source, &params.code),
        ),
    );
    table
}
