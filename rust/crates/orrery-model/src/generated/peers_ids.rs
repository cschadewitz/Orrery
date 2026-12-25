//! Generated from packages/core/src/peers/ids.ts by rust/schema-export. Do not edit.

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
