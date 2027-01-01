//! Bring-your-own-key for review judges (#701) on #336 secret references. This is the judge
//! connection's [`JudgeCredentialService`], backed by the `secrets:` catalog, the run-bound #336 use
//! check and the daemon's own machine:
//!
//! ```yaml
//! secrets:
//!   judge-key: { host: local, provider: env, name: JUDGE_API_KEY, destination: "https://judge.example" }
//! ```
//!
//! - Only `provider: env` for now. A file path names a file only lexically, and this version cannot
//!   bind delivery to the file a read actually opens, so a file-backed judge key is refused (config
//!   check and use).
//! - Only a secret **pinned** to the judge's destination can be used, and a pinned secret is never
//!   delivered to an agent or MCP server (`validate_secret_references`, `plan_session_secrets`).
//!   Neither use falls back to the other.
//! - The value is read on the host the judge connection runs on, which must be a local host (the
//!   daemon's machine). A reference bound to any other host is unavailable; there is no fallback to a
//!   value found elsewhere.
//! - Every use is asked of the run-bound use check, with the purpose `review-judge` and the pinned
//!   destination: only a grant for that purpose and destination covers it (or `*`), never a grant for
//!   delivery to an agent. The full, awaited check runs before the value is read. Then, after every
//!   awaited step including the caller's last one (`before_handoff`, the disclosure grant), the
//!   dispatch boundary runs synchronously in the turn that calls the sender: cancellation, the catalog
//!   unchanged since the read, and the grant re-decided from current credentials.
//! - A secret read from the same source as a secret with another pin (or none) is refused, so
//!   declaring the same variable or file twice cannot side-step a pin.
//! - Nothing is cached. The catalog is read again at every describe and every use, and the value at
//!   every use, so a rotated value is picked up and a re-pinned or re-bound reference stops working.
//! - The value reaches only the sender, inside the one `consume` call, as a handle that does not
//!   print it and stops revealing it once that call settles or the use is cancelled, whichever is
//!   first. This makes no sender trusted. Every refusal is a fixed code, never a value or provider
//!   text.
//!
//! From packages/agents/src/review-judge/secret-credentials.ts.

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, LocalBoxFuture, OrreryError, Result};
use orrery_contracts::agents::{AuthorizeSecretUse, SecretPurpose, SecretUse};
use orrery_guards::secrets::{secret_host_binding, secret_source_binding};
use orrery_hosts::local_host::read_local_secret;
use orrery_model::secrets::{self, SecretRealm, secret_purpose, secret_source, shares_pinned_source};
use orrery_model::{HostSpec, SecretDefinition, SecretSource, SecretsConfig};

use crate::connection::{
    ConsumeCredential, JUDGE_DISCLOSURE_PURPOSE, JudgeCredentialBinding, JudgeCredentialService, JudgeCredentialUse,
    OpaqueCredentialRef,
};

/// The prefix of a credential reference id that names a #336 secret.
pub const JUDGE_SECRET_REF_PREFIX: &str = "secret:";
pub const JUDGE_SECRET_CREDENTIAL_KIND: &str = "judge-secret/v1";

/// The opaque reference a judge connection carries for secret `id`. It holds no value.
pub fn judge_secret_ref(id: &str) -> OpaqueCredentialRef {
    OpaqueCredentialRef {
        id: format!("{JUDGE_SECRET_REF_PREFIX}{id}"),
    }
}

/// Fixed reasons a use is refused. Never a value, a path's contents or a provider's own words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JudgeSecretRefusal {
    Cancelled,
    NotASecretRef,
    Undefined,
    NotPinned,
    WrongDestination,
    WrongPurpose,
    WrongHost,
    UnsupportedHost,
    AliasedSource,
    Reconfigured,
    FileUnsupported,
    Unauthorized,
    Missing,
}

impl JudgeSecretRefusal {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
            Self::NotASecretRef => "not-a-secret-ref",
            Self::Undefined => "undefined",
            Self::NotPinned => "not-pinned",
            Self::WrongDestination => "wrong-destination",
            Self::WrongPurpose => "wrong-purpose",
            Self::WrongHost => "wrong-host",
            Self::UnsupportedHost => "unsupported-host",
            Self::AliasedSource => "aliased-source",
            Self::Reconfigured => "reconfigured",
            Self::FileUnsupported => "file-unsupported",
            Self::Unauthorized => "unauthorized",
            Self::Missing => "missing",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JudgeSecretRefused(pub JudgeSecretRefusal);

impl fmt::Display for JudgeSecretRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "judge credential refused: {}", self.0.as_str())
    }
}

impl std::error::Error for JudgeSecretRefused {}

/// What the sender receives: a handle that reveals the value only while its one use lasts. It never
/// appears in a debug print.
#[derive(Clone)]
pub struct JudgeSecretCredential {
    destination: String,
    held: Rc<RefCell<Option<String>>>,
}

impl JudgeSecretCredential {
    /// The destination this value is pinned to. A sender for any other destination must refuse it.
    pub fn destination(&self) -> &str {
        &self.destination
    }

    /// The value, during the `consume` call it was handed to. Fails after that call settles.
    pub fn reveal(&self) -> std::result::Result<String, JudgeSecretRefused> {
        self.held
            .borrow()
            .clone()
            .ok_or(JudgeSecretRefused(JudgeSecretRefusal::Cancelled))
    }
}

impl fmt::Debug for JudgeSecretCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{JUDGE_SECRET_CREDENTIAL_KIND} {}]", self.destination)
    }
}

/// One use's hold on the value, which clears it when the use ends, however it ends.
struct Lease(Rc<RefCell<Option<String>>>);

impl Lease {
    fn new(value: String) -> Self {
        Self(Rc::new(RefCell::new(Some(value))))
    }

    fn credential(&self, destination: &str) -> JudgeSecretCredential {
        JudgeSecretCredential {
            destination: destination.to_owned(),
            held: Rc::clone(&self.0),
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.0.borrow_mut().take();
    }
}

/// Reads one value: the secret's id, its source and the host's id.
pub type ReadSecret = Rc<dyn Fn(String, SecretSource, String) -> LocalBoxFuture<'static, Result<String>>>;

pub struct SecretJudgeCredentialOptions {
    /// The secrets catalog as configured now. Read again at every describe and every use.
    pub secrets: Rc<dyn Fn() -> Option<SecretsConfig>>,
    /// The host the judge connection runs on: a local host, the daemon's own machine.
    pub host: HostSpec,
    /// The #336 use check bound to the run whose action is judged. Asked before every read.
    pub authorize: AuthorizeSecretUse,
    /// The same decision, answered synchronously from the run owner's credentials as they are at that
    /// moment. Asked at the hand-off itself, after every awaited check, in the turn that calls the
    /// sender: a grant revoked while anything was awaited stops the dispatch.
    pub authorized_now: Rc<dyn Fn(&[SecretUse]) -> bool>,
    /// The agent whose action is judged, recorded in the use as a session open records it.
    pub agent_id: String,
    /// Reads one value on `host`: the local host's reader unless given; tests inject a fake.
    pub read: Option<ReadSecret>,
}

/// The credential service a judge connection resolves its key through. Make one per run (the use
/// check is bound to it), and pass it to `prepare_plain_rule_judge` as `credentials`.
pub struct SecretJudgeCredentials {
    secrets: Rc<dyn Fn() -> Option<SecretsConfig>>,
    host: HostSpec,
    authorize: AuthorizeSecretUse,
    authorized_now: Rc<dyn Fn(&[SecretUse]) -> bool>,
    agent_id: String,
    read: ReadSecret,
}

/// A judge's key as configured now, after every check on the catalog.
struct Current {
    definition: SecretDefinition,
    destination: String,
}

impl Current {
    /// Exactly where and for what a value is read; any difference between two reads of the catalog is
    /// a refusal.
    fn same_as(&self, other: &Self) -> bool {
        let identity = |current: &Self| {
            let def = &current.definition;
            (
                def.host().to_owned(),
                secret_source(def),
                current.destination.clone(),
                secret_purpose(def),
            )
        };
        identity(self) == identity(other)
    }
}

/// The secret id an opaque reference names, or `None` when it is not a #336 secret reference.
fn secret_id(reference: &OpaqueCredentialRef) -> Option<&str> {
    reference
        .id
        .strip_prefix(JUDGE_SECRET_REF_PREFIX)
        .filter(|id| !id.is_empty())
}

/// Pinned for judging, and not for another purpose (a feedback trigger's token).
fn for_judging(def: &SecretDefinition) -> bool {
    secret_purpose(def) == Some(secrets::SecretPurpose::ReviewJudge)
}

impl SecretJudgeCredentials {
    pub fn new(options: SecretJudgeCredentialOptions) -> Self {
        let SecretJudgeCredentialOptions {
            secrets,
            host,
            authorize,
            authorized_now,
            agent_id,
            read,
        } = options;
        let local: ReadSecret =
            Rc::new(|id, source, host| Box::pin(async move { read_local_secret(&id, &source, &host).await }));
        Self {
            secrets,
            host,
            authorize,
            authorized_now,
            agent_id,
            read: read.unwrap_or(local),
        }
    }

    fn on_this_machine(&self) -> bool {
        matches!(self.host, HostSpec::Local(_))
    }

    /// Every check on the catalog as configured now, for this use. Synchronous.
    fn current(&self, id: &str, usage: &JudgeCredentialUse) -> std::result::Result<Current, JudgeSecretRefusal> {
        let catalog = (self.secrets)().unwrap_or_default();
        let def = catalog.get(id).ok_or(JudgeSecretRefusal::Undefined)?;
        let destination = def.destination().ok_or(JudgeSecretRefusal::NotPinned)?;
        if !for_judging(def) {
            return Err(JudgeSecretRefusal::WrongPurpose);
        }
        if !matches!(def, SecretDefinition::Env(_)) {
            return Err(JudgeSecretRefusal::FileUnsupported);
        }
        if shares_pinned_source(Some(&catalog), id, SecretRealm::One) {
            return Err(JudgeSecretRefusal::AliasedSource);
        }
        if usage.purpose != JUDGE_DISCLOSURE_PURPOSE || usage.grant_ref.is_empty() {
            return Err(JudgeSecretRefusal::WrongPurpose);
        }
        if usage.destination != destination {
            return Err(JudgeSecretRefusal::WrongDestination);
        }
        if def.host() != self.host.id() {
            return Err(JudgeSecretRefusal::WrongHost);
        }
        if !self.on_this_machine() {
            return Err(JudgeSecretRefusal::UnsupportedHost);
        }
        Ok(Current {
            destination: destination.to_owned(),
            definition: def.clone(),
        })
    }

    /// The use the grant must cover: this purpose and the pinned destination, never agent delivery.
    fn secret_use(&self, id: &str, current: &Current) -> SecretUse {
        SecretUse {
            secret: id.to_owned(),
            provider: current.definition.provider().to_owned(),
            host_id: self.host.id().to_owned(),
            host_binding: secret_host_binding(&self.host),
            agent_id: self.agent_id.clone(),
            purpose: Some(SecretPurpose::ReviewJudge),
            destination: Some(current.destination.clone()),
            source_binding: Some(secret_source_binding(&secret_source(&current.definition))),
        }
    }
}

#[async_trait(?Send)]
impl JudgeCredentialService for SecretJudgeCredentials {
    async fn describe(
        &self,
        reference: &OpaqueCredentialRef,
        signal: &AbortSignal,
    ) -> Result<Option<JudgeCredentialBinding>> {
        signal.check()?;
        let catalog = (self.secrets)().unwrap_or_default();
        let Some((id, def)) = secret_id(reference).and_then(|id| Some((id, catalog.get(id)?))) else {
            return Ok(None);
        };
        Ok(Some(JudgeCredentialBinding {
            ref_id: reference.id.clone(),
            // An unpinned secret has no destination, so the connection refuses it as a mismatch.
            destination: def.destination().unwrap_or("").to_owned(),
            available: def.destination().is_some()
                && for_judging(def)
                && matches!(def, SecretDefinition::Env(_))
                && def.host() == self.host.id()
                && self.on_this_machine()
                && !shares_pinned_source(Some(&catalog), id, SecretRealm::One),
        }))
    }

    async fn with_credential(
        &self,
        reference: &OpaqueCredentialRef,
        usage: &JudgeCredentialUse,
        signal: &AbortSignal,
        consume: ConsumeCredential,
        before_handoff: Option<LocalBoxFuture<'static, Result<()>>>,
    ) -> Result<String> {
        let refuse = |code: JudgeSecretRefusal| {
            let code = if signal.aborted() {
                JudgeSecretRefusal::Cancelled
            } else {
                code
            };
            OrreryError::foreign(JudgeSecretRefused(code))
        };
        let live = || {
            if signal.aborted() {
                Err(refuse(JudgeSecretRefusal::Cancelled))
            } else {
                Ok(())
            }
        };
        live()?;
        let id = secret_id(reference).ok_or_else(|| refuse(JudgeSecretRefusal::NotASecretRef))?;
        let before = self.current(id, usage).map_err(refuse)?;
        // The full check (run root, durable owner, current grant), before the read: an unauthorized use
        // reads nothing.
        (self.authorize)(vec![self.secret_use(id, &before)])
            .await
            .map_err(|_| refuse(JudgeSecretRefusal::Unauthorized))?;
        live()?;
        let source = secret_source(&before.definition);
        let value = (self.read)(id.to_owned(), source, self.host.id().to_owned())
            .await
            .map_err(|_| refuse(JudgeSecretRefusal::Missing))?;
        live()?;
        // The caller's last awaited check (the disclosure grant). Nothing is awaited after it.
        if let Some(before_handoff) = before_handoff {
            before_handoff.await?;
        }

        // The dispatch boundary, all synchronous and in the turn that calls `consume`: the catalog is
        // the one the value was read for, the grant covers this use now, and the use is not cancelled.
        live()?;
        let after = self.current(id, usage).map_err(refuse)?;
        if !after.same_as(&before) {
            return Err(refuse(JudgeSecretRefusal::Reconfigured));
        }
        if !(self.authorized_now)(&[self.secret_use(id, &after)]) {
            return Err(refuse(JudgeSecretRefusal::Unauthorized));
        }
        let lease = Lease::new(value);
        // Cancellation ends the lease at once, even while the sender still holds the handle.
        let held = Rc::clone(&lease.0);
        let _ends = signal.on_abort(move |_| {
            held.borrow_mut().take();
        });
        consume(lease.credential(&after.destination)).await
    }
}
