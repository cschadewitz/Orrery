//! Generated from packages/core/src/peers/ids.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;

/// A collaboration scope: for the `run` kind, one root run and every run under it. Opaque.
pub type PeerScopeId = String;

/// A participant's address: stable for one step visit across retries and replaced sessions.
pub type PeerParticipantId = String;

/// One message, the same for every recipient and every redelivery.
pub type PeerMessageId = String;

/// One claim of a batch of deliveries by one recipient generation.
pub type PeerClaimId = String;

/// One participant capability token (the stdio shim's, #1855). Names the token, never its secret.
pub type PeerTokenId = String;

/// A collaboration group's name, as the configuration declares it (`collaboration.groups`) and a
/// workflow node selects it. Lower-case words joined by hyphens, like an agent id.
pub type PeerGroupName = String;

/// `PeerScopeIdSchema`
pub static PEER_SCOPE_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 633);
/// `PeerParticipantIdSchema`
pub static PEER_PARTICIPANT_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 634);
/// `PeerMessageIdSchema`
pub static PEER_MESSAGE_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 635);
/// `PeerClaimIdSchema`
pub static PEER_CLAIM_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 636);
/// `PeerTokenIdSchema`
pub static PEER_TOKEN_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 637);
/// `PeerGroupNameSchema`
pub static PEER_GROUP_NAME_SCHEMA: Schema = Schema::at(&super::GRAPH, 638);
