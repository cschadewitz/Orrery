//! The journal of credentials enrollment issued and that are not (or no longer) the active one.
//!
//! An entry is written before the request that issues it and before any record that replaces it is
//! published, so neither a lost answer nor a crash leaves a credential valid on the remote and unknown
//! here. It leaves the journal only once the daemon that issued it is proven (the entry's unique label
//! found in that daemon's own credential list, over the same route and keys, at the same workspace when
//! known) and has revoked it.
//!
//! One journal per purpose, beside its record. Delegation's is the file and the schema from before
//! purposes; another purpose's entries are never written into it.

use std::sync::LazyLock;

use orrery_base::{Clock, Json, OrreryError, Result, SystemClock, node_path};
use orrery_js::json::{parse, stringify_indent};
use orrery_schema::{Function, Kind, Node, Object, Rest, Schema};
use orrery_sys::fs::{RmOptions, sync as fs};
use serde::{Deserialize, Serialize};

use super::files::{sync_dir, write_atomic};
use super::{Enrollment, durable_enrollment, label_schema, matching, optional, text_of, token_file_schema};
use crate::generated::{ENROLLED_ROUTE_SCHEMA, EnrolledRoute};
use crate::purposes::EnrollmentPurpose;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingRevoke {
    /// The unique label it was issued under: how the issuing store is found, even without an id.
    pub label: String,
    pub principal: String,
    /// Unknown when the issuing answer never arrived or could not be trusted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
    /// Its generation file (`<remote>.<credential id>.token`), kept until it is revoked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_file: Option<String>,
    pub route: EnrolledRoute,
    pub keys: String,
    /// Unknown when enrollment stopped before the daemon named its workspace.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    pub reason: String,
    pub since: String,
    /// Why the last attempt left it here, for the person.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unresolved: Option<String>,
}

impl PendingRevoke {
    /// The credential an enrollment holds, if enrollment issued it: what is left to revoke once the
    /// record no longer names it.
    pub(super) fn of(record: &Enrollment, reason: &str) -> Option<Self> {
        let label = record.label.clone().filter(|_| record.issued)?;
        Some(PendingRevoke {
            label,
            principal: record.principal_id.clone(),
            credential_id: Some(record.credential_id.clone()),
            token_file: record.token_file.clone(),
            route: record.route.clone(),
            keys: record.keys.clone(),
            workspace_id: Some(record.workspace_id.clone()),
            reason: reason.to_owned(),
            since: SystemClock.iso_now(),
            unresolved: None,
        })
    }
}

#[derive(Serialize)]
struct Journal<'a> {
    version: u8,
    entries: &'a [PendingRevoke],
}

/// Not in the exported schemas, so it has no hash there.
static NAMES_ITS_OWN_TOKEN: Function = Function::is(
    "daemon/src/delegation/enrollment.ts#pendingRevokeSchema",
    "",
    |entry| match (entry.get("tokenFile"), entry["credentialId"].as_str()) {
        (None, _) => true,
        (Some(file), id) => id.is_some_and(|id| {
            file.as_str()
                .is_some_and(|file| file.ends_with(&format!(".{id}.token")))
        }),
    },
);

fn journal_schema(purpose: EnrollmentPurpose) -> Schema {
    let object = |shape: Vec<(&str, Schema)>| {
        let shape = shape
            .into_iter()
            .map(|(name, field)| (name.to_owned(), field))
            .collect();
        Schema::build(Node::new(Kind::Object(Object::new(shape, Rest::Refused))))
    };
    let entry = object(vec![
        ("label", label_schema(purpose)),
        ("principal", text_of(1)),
        ("credentialId", optional(matching("^[A-Za-z0-9_-]{12}$"))),
        ("tokenFile", optional(token_file_schema(purpose))),
        ("route", ENROLLED_ROUTE_SCHEMA.clone()),
        ("keys", text_of(1)),
        ("workspaceId", optional(text_of(1))),
        ("reason", text_of(0)),
        ("since", text_of(0)),
        ("unresolved", optional(text_of(0))),
    ])
    .refine(&NAMES_ITS_OWN_TOKEN, &[], "tokenFile names another credential");
    object(vec![
        ("version", Schema::build(Node::new(Kind::Literal(vec![Json::from(1)])))),
        ("entries", Schema::build(Node::new(Kind::Array(entry)))),
    ])
}

pub fn pending_revoke_file(file: &str) -> String {
    format!("{file}.pending-revoke")
}

/// Credentials of a purpose still to be revoked for this remote. Unreadable refuses, so none is
/// forgotten.
pub fn read_pending_revokes(file: &str, purpose: EnrollmentPurpose) -> Result<Vec<PendingRevoke>> {
    static SCHEMAS: LazyLock<Vec<Schema>> =
        LazyLock::new(|| EnrollmentPurpose::ALL.iter().copied().map(journal_schema).collect());
    #[derive(Deserialize)]
    struct Read {
        entries: Vec<PendingRevoke>,
    }

    let text = match fs::read_text(pending_revoke_file(file)) {
        Ok(text) => text,
        Err(error) if error.is("ENOENT") => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let journal = parse(&text).map_err(OrreryError::foreign)?;
    Ok(SCHEMAS[purpose as usize].read::<Read>(&journal)?.entries)
}

pub(super) fn write_pending_revokes(file: &str, entries: &[PendingRevoke]) -> Result<()> {
    if entries.is_empty() {
        fs::rm(pending_revoke_file(file), RmOptions::force())?;
        return sync_dir(node_path::dirname(file), durable_enrollment());
    }
    let journal = stringify_indent(&Journal { version: 1, entries }, 2);
    write_atomic(&pending_revoke_file(file), &journal, true)
}
