//! Generated from packages/daemon/src/delegation/peer-bridge.ts by rust/schema-export. Do not edit.

use orrery_model::generated::model_run::RunCollaboration;

/// The `collaboration` admit field (`hello.admitFields` lists it): admission of a delegated run
/// names the parent's group, so the remote records it on the run (`run.created.collaboration`) and
/// serves its bridge for that run, that group and mirrors from that workspace only. The schema is
/// core's `RunCollaborationSchema`: `{ group, workspaceId, scopeId }`.
pub type PeerCollaborationAdmit = RunCollaboration;
