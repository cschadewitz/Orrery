//! A delegated agent session: a workflow run on another Orrery daemon (#883). From
//! packages/daemon/src/delegation/daemon-session.ts.

/// The calls a delegation makes. A daemon that does not answer all of them cannot take one.
pub const DELEGATION_METHODS: &[&str] = &[
    "hello",
    "operator.discover",
    "runs.admit",
    "admissions.find",
    "admissions.fence",
    "admissions.get",
    "admissions.reconcile",
    "runs.get",
    "runs.events",
    "runs.cancel",
    "inputs.list",
    "inputs.answer",
    "artifacts.list",
    "artifacts.get",
];
