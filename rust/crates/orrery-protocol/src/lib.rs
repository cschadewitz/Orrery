//! The wire contract: types generated from packages/protocol, the envelope, the handshake and version rules.
//!
//! Pieces: SCHEMA (the types) and SERVER (the envelope, errors, handshake, versions, subscriptions).
//! See rust/PORTING.md.
//!
//! The generated types are here under their TypeScript names. rust/schema-export/README.md has the rules.

#[rustfmt::skip]
#[allow(clippy::large_enum_variant, clippy::doc_lazy_continuation, clippy::doc_overindented_list_items)]
pub mod generated;

pub mod agents;
pub mod artifacts;
pub mod config;
pub mod config_presentation;
pub mod coordinator;
pub mod coordinator_relay;
pub mod dashboard;
pub mod dashboard_files;
pub mod dashboard_sessions;
pub mod dashboard_signin;
pub mod devices;
pub mod files;
pub mod hooks;
pub mod host_resources;
pub mod linked_daemons;
pub mod mobile;
pub mod mobile_push;
pub mod one_off;
pub mod one_off_card;
pub mod operator_reads;
pub mod operator_tools;
pub mod read_projections;
pub mod remote_access;
pub mod remotes;
pub mod runs;
pub mod session_tools;
pub mod tailnet;
pub mod templates;
pub mod workflow_drafts;

pub use coordinator_relay::*;
pub mod first_run_fence;

pub use dashboard::{DashboardPacketKind, is_dashboard_unchanged, parse_dashboard_packet};
pub use dashboard_signin::*;
pub use devices::{PairingDelivery, PairingProof, pairing_delivery_proof_message, pairing_proof_message};
pub use generated::*;
pub use hooks::{hook_delivery_for_reader, hooks_test_for_reader};
pub use mobile::{
    MobileConsequence, MobileErrorCode, MobilePacketKind, MobileRenewal, MobileSignedCommand,
    mobile_command_signing_message, mobile_renew_proof_message, parse_mobile_invalidated, parse_mobile_packet,
};
pub use mobile_push::*;
pub use read_projections::{ProjectionDecodeResult, ProjectionRefusal, ProjectionRejectReason};

pub mod admission_retry;
pub mod agent_ui;
pub mod agent_ui_catalog;
pub mod agent_ui_example;
pub mod agent_ui_limits;
pub mod agent_ui_spec;
pub mod inputs;
pub mod judge;
pub mod live_sessions;
pub mod maintenance;
pub mod peers;
pub mod refinements;
pub mod request_submission;
pub mod revision_input;

pub use agent_ui::ui_catalog;
pub use agent_ui_catalog::{UI_COMPONENTS, UI_DATA_SOURCES, ui_component, ui_data_source};
pub use agent_ui_limits::{ui_inert_text, ui_text_problem};
pub use agent_ui_spec::{
    NewerMinor, UiReadNode, UiReadSpec, UiSpecIssue, ValidUiSpec, ui_nodes, ui_params_fit, ui_spec_sources,
    validate_ui_spec,
};
pub mod envelope;
pub mod errors;
pub mod event_support;
pub mod handshake;
pub mod legacy_wire;
pub mod status;
pub mod subscriptions;
pub mod url_text;
pub mod version;

pub use agents::agent_kind_of;
pub use artifacts::is_text_media_type;
pub use config_presentation::{
    CONFIG_PRESENTATION, ConfigFieldPresentation, config_presentation_for, needs_own_config_presentation,
    with_config_presentation,
};
pub use envelope::parse_message;
pub use errors::{ProtocolFault, ProtocolOnlyErrorCode, protocol_error, wire_error};
pub use event_support::event_type_readable;
pub use handshake::{announced_capabilities, deployment_for_reader};
pub use legacy_wire::reading_legacy_version;
pub use operator_reads::{discovered_operations, discovered_permissions};
pub use operator_tools::*;
pub use runs::{
    RunsListPlace, compare_runs_list_order, is_after_runs_list_cursor, parse_runs_list_cursor, runs_list_cursor,
};
pub use session_tools::*;
pub use status::{RunDisplayContext, WaitKind, display_status_for_run, display_status_for_step, wait_kind};
pub use subscriptions::socket_url_for;
pub use url_text::without_trailing_slashes;
pub use version::{
    CLIENT_PROTOCOL_WINDOW, HelloOffer, PREVIOUS_PROTOCOL, PROTOCOL_WINDOW, ProtocolRelation, ProtocolWindow,
    daemon_relation, describe_protocol_refusal, format_protocol_version, hello_offer, is_compatible,
    negotiate_protocol, window_of,
};
pub use workflow_drafts::draft_graph_key;
