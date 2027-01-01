//! A feedback trigger's tokens (#1852, experimental flag `feedback-triggers`): the read token
//! (`feedback-source`) and the publish token (`feedback-publisher`), modelled on the review
//! judge's pinned key (#701, `secret_credentials.rs` in orrery-judge).
//!
//! ```yaml
//! secrets:
//!   gh-read:    { host: local, provider: env, name: GH_READ_TOKEN,
//!                 destination: "https://api.github.com", purpose: feedback-source }
//! ```
//!
//! - Only a secret **pinned** to a destination **for that purpose** is ever read for it. A pinned
//!   secret is never delivered to an agent or MCP server (`validate_secret_references`), its
//!   variable is withheld from every agent (`pinned_env_names`), and a judge refuses any purpose but
//!   its own. A value read from the same source as a secret with another pin is refused.
//! - Only `provider: env` on a local host: the daemon's own machine reads it.
//! - The use is decided for a **principal** (the trigger's own, issued at enrollment), not a run:
//!   one of that principal's current credentials must hold a `feedbackSecrets` entry naming exactly
//!   this secret, provider, host and its endpoint binding, purpose, destination and source. There is
//!   no wildcard; `secrets: "*"` does not cover it. A revoked or expired credential stops the next
//!   read.
//! - Nothing is cached. Every read checks the catalog and the grant, reads the value, then checks
//!   both again, with nothing awaited, before handing it over, so a re-pin, a re-bind or a revocation
//!   while the read was awaited refuses it.
//! - **`read` alone is an eligibility check, not a destination guarantee.** It decides whether this
//!   principal may have this value for this purpose and destination; it cannot see where the caller
//!   then sends it. The destination is enforced at the network hand-off by `feedback_secret_token`,
//!   the token reader given to the GitHub transport: the transport calls it per request, paging links
//!   and redirects included, only after checking the URL is on its endpoint (and in its repository
//!   scope), and the reader passes the transport's canonical endpoint as the destination and refuses a
//!   URL outside it. Destinations are compared in the canonical form of `canonical_api_destination`,
//!   which config validation requires a feedback pin to be written in.
//! - Refusals are fixed codes, never a value or a provider's words. Each decision is audited as a
//!   `secret.use` by ids only.
//!
//! What this is not: it keeps the value away from agents and from Orrery's records. It does not
//! stop a process with the daemon's own privileges from reading the daemon's environment.
//!
//! From packages/daemon/src/auth/feedback-secret.ts. `feedbackSecretGrantEntry` and
//! `feedbackEnrollmentToken` are for `orrery triggers enroll`, which the daemon does not run.

use std::fmt;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock as _, LocalBoxFuture, OrreryError, Result, SystemClock};
use orrery_guards::secrets::{secret_host_binding, secret_source_binding};
use orrery_hosts::local_host::read_local_secret;
use orrery_model::features::feature_enabled;
use orrery_model::secrets::{
    SecretPurpose, SecretRealm, canonical_api_destination, secret_purpose, secret_source, shares_pinned_source,
};
use orrery_model::{HostSpec, SecretDefinition, SecretSource, SecretsConfig};
use url::Url;

use crate::audit::{AuditActor, AuditEvent, AuditOutcome, AuditRecord, AuditSink, AuditTarget, AuditTransport, cut};
use crate::principal::{
    FeedbackSecretGrantEntry, FeedbackSecretProvider, FeedbackSecretPurpose, Principal, PrincipalKind,
    feedback_grant_covers,
};

#[cfg(test)]
mod tests;

/// Fixed reasons a read is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedbackSecretRefusal {
    Disabled,
    Undefined,
    NotPinned,
    WrongPurpose,
    WrongDestination,
    FileUnsupported,
    AliasedSource,
    UnsupportedHost,
    Unauthorized,
    Missing,
    Reconfigured,
}

impl FeedbackSecretRefusal {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Undefined => "undefined",
            Self::NotPinned => "not-pinned",
            Self::WrongPurpose => "wrong-purpose",
            Self::WrongDestination => "wrong-destination",
            Self::FileUnsupported => "file-unsupported",
            Self::AliasedSource => "aliased-source",
            Self::UnsupportedHost => "unsupported-host",
            Self::Unauthorized => "unauthorized",
            Self::Missing => "missing",
            Self::Reconfigured => "reconfigured",
        }
    }
}

/// A read refused. Behind an `OrreryError`: `error.downcast_ref::<FeedbackSecretRefused>()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeedbackSecretRefused {
    pub code: FeedbackSecretRefusal,
}

impl fmt::Display for FeedbackSecretRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "feedback trigger token refused: {}", self.code.as_str())
    }
}

impl std::error::Error for FeedbackSecretRefused {}

impl From<FeedbackSecretRefused> for OrreryError {
    fn from(refused: FeedbackSecretRefused) -> Self {
        OrreryError::foreign(refused)
    }
}

type Checked<T> = std::result::Result<T, FeedbackSecretRefused>;

fn refuse<T>(code: FeedbackSecretRefusal) -> Checked<T> {
    Err(FeedbackSecretRefused { code })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackSecretRequest {
    /// The principal the read is for: the trigger's own.
    pub principal_id: String,
    pub secret: String,
    pub purpose: FeedbackSecretPurpose,
    /// Where the caller will send it. Must be exactly the secret's pin.
    pub destination: String,
}

/// Reads one value: the secret's id, its source and the id of the host it is on.
pub type ReadFeedbackSecret = Rc<dyn Fn(String, SecretSource, String) -> LocalBoxFuture<'static, Result<String>>>;

#[derive(Clone)]
pub struct FeedbackSecretsOptions {
    /// The secrets catalog as configured now.
    pub secrets: Rc<dyn Fn() -> Option<SecretsConfig>>,
    /// The configured host `id` now, if any.
    pub host: Rc<dyn Fn(&str) -> Option<HostSpec>>,
    /// That principal's current authorities: unrevoked, unexpired, read now.
    pub principals: Rc<dyn Fn(&str) -> Vec<Principal>>,
    /// Defaults to the local host's reader; tests inject a fake.
    pub read: Option<ReadFeedbackSecret>,
    pub audit: Option<Rc<dyn AuditSink>>,
    /// Defaults to the `feedback-triggers` flag.
    pub enabled: Option<Rc<dyn Fn() -> bool>>,
}

struct Pinned {
    def: SecretDefinition,
    purpose: FeedbackSecretPurpose,
    destination: String,
    spec: HostSpec,
}

/// Every check on the catalog as configured now, for secret `id`.
fn pinned(secrets: &SecretsConfig, host: &dyn Fn(&str) -> Option<HostSpec>, id: &str) -> Checked<Pinned> {
    let Some(def) = secrets.get(id) else {
        return refuse(FeedbackSecretRefusal::Undefined);
    };
    let Some(destination) = def.destination() else {
        return refuse(FeedbackSecretRefusal::NotPinned);
    };
    let purpose = match secret_purpose(def) {
        Some(SecretPurpose::FeedbackSource) => FeedbackSecretPurpose::Source,
        Some(SecretPurpose::FeedbackPublisher) => FeedbackSecretPurpose::Publisher,
        Some(SecretPurpose::ReviewJudge | SecretPurpose::TrackerSource) | None => {
            return refuse(FeedbackSecretRefusal::WrongPurpose);
        }
    };
    // Config validation refuses a pin not written canonically; refuse it here too.
    if canonical_api_destination(destination).as_deref() != Some(destination) {
        return refuse(FeedbackSecretRefusal::WrongDestination);
    }
    if !matches!(def, SecretDefinition::Env(_)) {
        return refuse(FeedbackSecretRefusal::FileUnsupported);
    }
    if shares_pinned_source(Some(secrets), id, SecretRealm::One) {
        return refuse(FeedbackSecretRefusal::AliasedSource);
    }
    match host(def.host()) {
        Some(spec @ HostSpec::Local(_)) => Ok(Pinned {
            def: def.clone(),
            purpose,
            destination: destination.to_owned(),
            spec,
        }),
        Some(HostSpec::Ssh(_)) | None => refuse(FeedbackSecretRefusal::UnsupportedHost),
    }
}

fn entry_of(id: &str, pin: Pinned) -> FeedbackSecretGrantEntry {
    FeedbackSecretGrantEntry {
        secret: id.to_owned(),
        provider: FeedbackSecretProvider::Env,
        host: pin.def.host().to_owned(),
        binding: secret_host_binding(&pin.spec),
        purpose: pin.purpose,
        destination: pin.destination,
        source: secret_source_binding(&secret_source(&pin.def)),
    }
}

#[async_trait(?Send)]
pub trait FeedbackSecrets {
    /// The value, read now, for this one use. A refusal is a `FeedbackSecretRefused`.
    async fn read(&self, request: FeedbackSecretRequest) -> Result<String>;
}

pub fn feedback_secrets(opts: FeedbackSecretsOptions) -> Rc<dyn FeedbackSecrets> {
    Rc::new(CatalogSecrets(opts))
}

/// The tokens of the configured catalog.
struct CatalogSecrets(FeedbackSecretsOptions);

impl CatalogSecrets {
    /// The catalog checks plus this request's purpose and destination; the grant entry it needs.
    fn decide(&self, request: &FeedbackSecretRequest) -> Checked<(FeedbackSecretGrantEntry, SecretSource)> {
        let enabled = match &self.0.enabled {
            Some(enabled) => enabled(),
            None => feature_enabled("feedback-triggers"),
        };
        if !enabled {
            return refuse(FeedbackSecretRefusal::Disabled);
        }
        let secrets = (self.0.secrets)().unwrap_or_default();
        let pin = pinned(&secrets, &*self.0.host, &request.secret)?;
        if pin.purpose != request.purpose {
            return refuse(FeedbackSecretRefusal::WrongPurpose);
        }
        if pin.destination != request.destination {
            return refuse(FeedbackSecretRefusal::WrongDestination);
        }
        let source = secret_source(&pin.def);
        Ok((entry_of(&request.secret, pin), source))
    }

    /// `decide`, and that a current credential of the principal names exactly that use.
    fn granted(&self, principal_id: &str, entry: &FeedbackSecretGrantEntry) -> Checked<()> {
        let held = (self.0.principals)(principal_id);
        let covered = held
            .iter()
            .any(|p| p.id == principal_id && feedback_grant_covers(p.feedback_secrets.as_ref(), entry));
        if covered {
            Ok(())
        } else {
            refuse(FeedbackSecretRefusal::Unauthorized)
        }
    }

    async fn checked(&self, request: &FeedbackSecretRequest) -> Checked<String> {
        let (before, source) = self.decide(request)?;
        self.granted(&request.principal_id, &before)?;
        let read = match &self.0.read {
            Some(read) => read(request.secret.clone(), source, before.host.clone()).await,
            None => read_local_secret(&request.secret, &source, &before.host).await,
        };
        let Ok(value) = read else {
            return refuse(FeedbackSecretRefusal::Missing);
        };
        // The hand-off, with nothing awaited: the catalog is the one the value was read for, and the
        // grant still covers it from the principal's credentials as they are now.
        let (after, _) = self.decide(request)?;
        if after != before {
            return refuse(FeedbackSecretRefusal::Reconfigured);
        }
        self.granted(&request.principal_id, &after)?;
        Ok(value)
    }

    fn audit(&self, request: &FeedbackSecretRequest, refused: Option<FeedbackSecretRefusal>) {
        let Some(audit) = &self.0.audit else { return };
        let outcome = match refused {
            Some(_) => AuditOutcome::Denied,
            None => AuditOutcome::Succeeded,
        };
        audit.record(AuditRecord {
            actor: Some(AuditActor {
                principal: cut(&request.principal_id, 200),
                kind: PrincipalKind::Credential,
                credential: None,
            }),
            target: Some(AuditTarget::from([
                ("secrets".to_owned(), cut(&request.secret, 200)),
                ("purpose".to_owned(), request.purpose.as_str().to_owned()),
            ])),
            code: refused.map(|_| "CONFIG_INVALID".to_owned()),
            reason: refused.map(|code| code.as_str().to_owned()),
            ..AuditRecord::new(
                SystemClock.iso_now(),
                AuditEvent::SecretUse,
                AuditTransport::Engine,
                outcome,
            )
        });
    }
}

#[async_trait(?Send)]
impl FeedbackSecrets for CatalogSecrets {
    async fn read(&self, mut request: FeedbackSecretRequest) -> Result<String> {
        let read = match canonical_api_destination(&request.destination) {
            Some(destination) => {
                request.destination = destination;
                self.checked(&request).await
            }
            None => refuse(FeedbackSecretRefusal::WrongDestination),
        };
        self.audit(&request, read.as_ref().err().map(|refused| refused.code));
        Ok(read?)
    }
}

/// What a token is read for at the network hand-off: what the GitHub transport passes its reader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackTokenHandoff {
    /// The transport's canonical endpoint.
    pub endpoint: String,
    /// The one URL the value goes to.
    pub url: String,
}

/// Whose secret a token reader reads, and for what.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackSecretUse {
    pub principal_id: String,
    pub secret: String,
    pub purpose: FeedbackSecretPurpose,
}

pub type FeedbackSecretToken = Rc<dyn Fn(FeedbackTokenHandoff) -> LocalBoxFuture<'static, Result<String>>>;

/// The token reader to give a feedback trigger's GitHub transport: each call reads `use_`'s secret
/// for the request the transport is about to send, with the transport's endpoint as the
/// destination, so the pin is checked against where the value actually goes. A URL that is not on
/// that endpoint is refused before anything is read. Refusals are `FeedbackSecretRefused`.
pub fn feedback_secret_token(secrets: Rc<dyn FeedbackSecrets>, use_: FeedbackSecretUse) -> FeedbackSecretToken {
    Rc::new(move |handoff| {
        let (secrets, use_) = (secrets.clone(), use_.clone());
        Box::pin(async move {
            let endpoint = canonical_api_destination(&handoff.endpoint).filter(|on| on_endpoint(on, &handoff.url));
            let Some(destination) = endpoint else {
                return Ok(refuse(FeedbackSecretRefusal::WrongDestination)?);
            };
            let request = FeedbackSecretRequest {
                principal_id: use_.principal_id,
                secret: use_.secret,
                purpose: use_.purpose,
                destination,
            };
            secrets.read(request).await
        })
    })
}

/// Whether `url` is `endpoint` or under it: same origin, under its path, no credentials.
fn on_endpoint(endpoint: &str, url: &str) -> bool {
    let (Ok(base), Ok(target)) = (Url::parse(endpoint), Url::parse(url)) else {
        return false;
    };
    let carries_credentials = !target.username().is_empty() || target.password().is_some_and(|word| !word.is_empty());
    if carries_credentials || target.origin() != base.origin() {
        return false;
    }
    let path = base.path().strip_suffix('/').unwrap_or(base.path());
    let under = target.path().strip_prefix(path);
    path.is_empty() || under.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}
