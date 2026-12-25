//! Generated from packages/core/src/peers/token.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

/// The environment variable that hands the shim its token's secret.
pub const PEER_TOKEN_ENV: &str = "ORRERY_SESSION_TOKEN";

/// Instead of `PEER_TOKEN_ENV`: the number of an inherited file descriptor to read the secret from, once.
pub const PEER_TOKEN_FD_ENV: &str = "ORRERY_SESSION_TOKEN_FD";

/// How long one token lives before it must be renewed.
pub const PEER_TOKEN_TTL_MS: i64 = 600_000;

/// What a token may do: the five peer tool calls, nothing else.
pub const PEER_TOKEN_SCOPE: &str = "peer-tools";

orrery_schema::string_enum! {
    /// Why a token stopped working. Kept with the revoked token's id for the audit log.
    pub enum PeerTokenRevocation {
        GenerationAdvanced = "generation-advanced",
        StepEnded = "step-ended",
        ParticipantClosed = "participant-closed",
        Expired = "expired",
        OwnerRevoked = "owner-revoked",
    }
}

/// What the daemon keeps about a token it issued. Never the secret.
///
/// Record validation only: a record whose times are malformed, reversed or further apart than
/// `PEER_TOKEN_TTL_MS` is refused here. Whether a token is live (the current time, its generation,
/// revocation and the owner's live grant) is still checked by the authority at every call.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerTokenClaims {
    pub token_id: String,
    pub scope_id: String,
    pub participant_id: String,
    pub generation: i64,
    /// The step run of the attempt it was issued for.
    pub step_run_id: String,
    pub issued_at: String,
    /// ISO 8601. After `createdAt`, by at most the TTL ceiling.
    pub expires_at: String,
    /// sha256 hex of the secret.
    pub secret_digest: String,
}

impl Serialize for PeerTokenClaims {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("tokenId", &self.token_id)?;
        map.serialize_entry("scope", "peer-tools")?;
        map.serialize_entry("scopeId", &self.scope_id)?;
        map.serialize_entry("participantId", &self.participant_id)?;
        map.serialize_entry("generation", &self.generation)?;
        map.serialize_entry("stepRunId", &self.step_run_id)?;
        map.serialize_entry("issuedAt", &self.issued_at)?;
        map.serialize_entry("expiresAt", &self.expires_at)?;
        map.serialize_entry("secretDigest", &self.secret_digest)?;
        map.end()
    }
}

impl PeerTokenClaims {
    pub const SCOPE: &'static str = "peer-tools";
}

/// `PeerTokenRevocationSchema`
pub static PEER_TOKEN_REVOCATION_SCHEMA: Schema = Schema::at(&super::GRAPH, 2231);
/// `PeerTokenClaimsSchema`
pub static PEER_TOKEN_CLAIMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2233);
orrery_schema::parsed!(PeerTokenClaims, PEER_TOKEN_CLAIMS_SCHEMA);
