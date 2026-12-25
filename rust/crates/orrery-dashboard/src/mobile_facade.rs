//! The mobile read facade (#472, protocol 2.121; incubating flag `mobile-companion`): the daemon's
//! side of `mobile.session`, `mobile.runs`, `mobile.run`, `mobile.attention` and `mobile.artifact`
//! (orrery-protocol's mobile.rs is the contract a phone reads them through). As of protocol 2.122 it
//! also admits `mobile.watch` (the feed itself is mobile_watch.rs) and `mobile.renew` (the renewal
//! itself is devices_model.rs), and limits how often one enrollment may ask.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_auth::Principal;
use orrery_auth::devices::{ArtifactBodies, DevicePolicyRecord};
use orrery_base::{Clock, ErrorCode, JsonObject, OrreryError, Result, json};
use orrery_protocol::mobile::{
    MOBILE_ARTIFACT_READS_PER_MINUTE, MOBILE_COMMAND_PREPARES_PER_MINUTE, MOBILE_COMMANDS_PER_MINUTE,
    MOBILE_READS_PER_MINUTE, MOBILE_RENEWALS_PER_MINUTE, MobileErrorCode,
};
use orrery_protocol::{ProtocolFault, ProtocolOnlyErrorCode, wire_error};

// ------------------------------------------------------------------ refusals

/// The one error a mobile read answers with for `code`: fixed words and `{ retryable }`.
pub fn mobile_error(code: MobileErrorCode) -> OrreryError {
    let message = code.message();
    let details = || -> JsonObject {
        [("retryable".to_owned(), json!(code.retryable()))]
            .into_iter()
            .collect()
    };
    match code {
        // Exactly what the transport and the guard say, so the three cannot be told apart.
        MobileErrorCode::AuthRequired => ProtocolFault::new(ProtocolOnlyErrorCode::AuthRequired, message).into(),
        MobileErrorCode::AuthInvalid => ProtocolFault::new(ProtocolOnlyErrorCode::AuthInvalid, message).into(),
        MobileErrorCode::AuthForbidden => ProtocolFault::new(ProtocolOnlyErrorCode::AuthForbidden, message).into(),
        MobileErrorCode::ProtocolMessage => ProtocolFault::new(ProtocolOnlyErrorCode::ProtocolMessage, message)
            .with_details(details())
            .into(),
        MobileErrorCode::RunNotFound => OrreryError::new(ErrorCode::RunNotFound, message).with_details(details()),
        MobileErrorCode::ArtifactMissing => {
            OrreryError::new(ErrorCode::ArtifactMissing, message).with_details(details())
        }
        MobileErrorCode::MobileUnavailable => {
            OrreryError::new(ErrorCode::MobileUnavailable, message).with_details(details())
        }
        MobileErrorCode::MobileRateLimited => {
            OrreryError::new(ErrorCode::MobileRateLimited, message).with_details(details())
        }
    }
}

/// Replace whatever was thrown by the fixed error for its code. A code the contract does not list
/// becomes `MOBILE_UNAVAILABLE`, so a store error, a path in a message or an agent's words in an
/// error can never reach a phone through a failure.
pub fn sanitize_mobile_error(error: &OrreryError) -> OrreryError {
    let code = MobileErrorCode::parse(&wire_error(error).code);
    mobile_error(code.unwrap_or(MobileErrorCode::MobileUnavailable))
}

// ------------------------------------------------------------------ how often

/// What an enrollment's calls are counted against.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MobileBucket {
    Reads,
    Artifacts,
    Renewals,
    Prepares,
    Commands,
}

impl MobileBucket {
    /// `MOBILE_RATE_LIMITS`: that many calls at once, refilled evenly over a minute.
    pub fn limit(self) -> i64 {
        match self {
            MobileBucket::Reads => MOBILE_READS_PER_MINUTE,
            MobileBucket::Artifacts => MOBILE_ARTIFACT_READS_PER_MINUTE,
            MobileBucket::Renewals => MOBILE_RENEWALS_PER_MINUTE,
            MobileBucket::Prepares => MOBILE_COMMAND_PREPARES_PER_MINUTE,
            MobileBucket::Commands => MOBILE_COMMANDS_PER_MINUTE,
        }
    }
}

/// Above this many tracked enrollments, the ones whose buckets have refilled are forgotten.
const RATE_LIMIT_PRUNE_AT: usize = 1024;

/// Token buckets keyed by enrollment, in memory. A restart forgets them, which only ever gives a
/// device a fresh allowance. Keyed by enrollment and not by credential, so renewing a credential does
/// not refill anything, and reached only after the caller is a verified, enrolled device, so the map
/// cannot be grown by anyone who is not one.
pub struct MobileRateLimiter {
    /// Bucket sizes other than [`MobileBucket::limit`], for a test.
    limits: HashMap<MobileBucket, i64>,
    clock: Rc<dyn Clock>,
    held: RefCell<IndexMap<String, HashMap<MobileBucket, Level>>>,
}

#[derive(Clone, Copy, Debug)]
struct Level {
    tokens: f64,
    at: i64,
}

impl MobileRateLimiter {
    pub fn new(limits: HashMap<MobileBucket, i64>, clock: Rc<dyn Clock>) -> Self {
        MobileRateLimiter {
            limits,
            clock,
            held: RefCell::default(),
        }
    }

    /// Spend one token from each of `buckets`, or none of them. False: the call is over a limit.
    pub fn take(&self, enrollment_id: &str, buckets: &[MobileBucket]) -> bool {
        let at = self.clock.now();
        let mut held = self.held.borrow_mut();
        let mut mine = held.get(enrollment_id).cloned().unwrap_or_default();
        let levels: Vec<f64> = buckets.iter().map(|bucket| self.level(&mine, *bucket, at)).collect();
        if levels.iter().any(|tokens| *tokens < 1.0) {
            return false;
        }
        for (bucket, tokens) in buckets.iter().zip(levels) {
            let tokens = tokens - 1.0;
            mine.insert(*bucket, Level { tokens, at });
        }
        if !held.contains_key(enrollment_id) && held.len() >= RATE_LIMIT_PRUNE_AT {
            held.retain(|_, mine| {
                mine.keys()
                    .any(|bucket| self.level(mine, *bucket, at) < self.size(*bucket))
            });
        }
        held.insert(enrollment_id.to_owned(), mine);
        true
    }

    fn size(&self, bucket: MobileBucket) -> f64 {
        self.limits.get(&bucket).copied().unwrap_or(bucket.limit()) as f64
    }

    fn level(&self, mine: &HashMap<MobileBucket, Level>, bucket: MobileBucket, at: i64) -> f64 {
        let size = self.size(bucket);
        let Some(last) = mine.get(&bucket) else { return size };
        // A clock that went back refills nothing; it never takes tokens away either.
        size.min(last.tokens + ((at - last.at).max(0) as f64 * size) / 60_000.0)
    }
}

// ------------------------------------------------------------------ who is asking

/// The device behind a call, as the credential store and the registry have it right now.
#[derive(Clone, Debug, PartialEq)]
pub struct MobileViewer {
    /// The device principal: its human principal's id, and the credential's own resource scope.
    pub principal: Principal,
    pub enrollment_id: String,
    pub policy_revision: String,
    /// The enrollment's artifact body grant (`DevicePolicy.artifactBodies`). Only `Allowlisted`, set
    /// by the owner, lets body text of an allowlisted media type leave for this device. Absent is
    /// `None`: metadata only.
    pub artifact_bodies: Option<ArtifactBodies>,
    pub credential_expires_at: String,
    /// When the registry last recorded this device as seen.
    pub last_seen_at: Option<String>,
    /// The enrollment's policy as the owner set it. Absent: read-only.
    pub policy: Option<DevicePolicyRecord>,
    /// The enrolled confirmation key (protocol 2.124), when the device registered one.
    pub confirm_key: Option<String>,
}

#[async_trait(?Send)]
pub trait MobileReadAuthority {
    /// The caller as it is now. Gives the `AUTH_*` refusal when it may no longer read.
    fn current(&self) -> Result<MobileViewer>;

    /// Record that the device was just seen. Throttled, and never a reason to fail a read.
    async fn seen(&self, _viewer: &MobileViewer) {}
}

// ------------------------------------------------------------------ the seam

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceLifetime {
    Durable,
    Live,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceState {
    Pending,
    Answered,
    Expired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceOwner {
    Available,
    Unavailable,
    Unknown,
}

/// One thing waiting on a person, as a source reports it. The facade writes the summary.
#[derive(Clone, Debug, PartialEq)]
pub struct MobileSourceAttention {
    /// An open name. One the contract does not know is sent as a generic row.
    pub source: String,
    pub run_id: String,
    pub step_run_id: Option<String>,
    pub request_id: Option<String>,
    pub lifetime: SourceLifetime,
    pub state: SourceState,
    pub owner: SourceOwner,
    pub opened_at: String,
    /// What the decision is about. Absent: evidence is `omitted`.
    pub artifact_ids: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MobileAttention {
    pub items: Vec<MobileSourceAttention>,
    pub waiting: i64,
}

#[async_trait(?Send)]
pub trait MobileAttentionProjection {
    /// What waits on a person within `principal`'s scope, in the order it should be worked through,
    /// and how many of those count toward the daemon's one `waiting` number.
    async fn read(&self, principal: &Principal) -> Result<MobileAttention>;
}

// ------------------------------------------------------------------ the facade

pub struct MobileFacade {
    limiter: MobileRateLimiter,
}

impl MobileFacade {
    /// Who is asking, as it is now, and one token from each of `buckets` for that enrollment: the same
    /// gate and the same allowance for the command surface (mobile_commands.rs).
    pub fn admit_device(&self, authority: &dyn MobileReadAuthority, buckets: &[MobileBucket]) -> Result<MobileViewer> {
        let viewer = authority.current()?;
        if !self.limiter.take(&viewer.enrollment_id, buckets) {
            return Err(mobile_error(MobileErrorCode::MobileRateLimited));
        }
        Ok(viewer)
    }
}
