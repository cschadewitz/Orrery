//! Generated from packages/daemon/src/delegation/enrollment.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

/// The route a remote was enrolled over: where ssh goes (and through which jump host) and which
/// daemon port and server it reaches there. A session over any other route is refused before
/// the bearer is used, even on the same pinned host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnrolledRoute {
    pub destination: String,
    pub ssh_port: Option<i64>,
    pub jump: Option<EnrolledRouteJump>,
    pub remote_port: Option<i64>,
    pub server_command: Option<String>,
    pub server_config: Option<String>,
    /// The tailnet node the remote is bound to (#1229), whose current address ssh dials. Absent
    /// on an unbound route, and on every record written before bindings existed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tailnet: Option<String>,
}

impl EnrolledRoute {
    /// The fields without a default. The others have theirs.
    pub fn new(destination: String) -> Self {
        Self {
            destination,
            ssh_port: None,
            jump: None,
            remote_port: None,
            server_command: None,
            server_config: None,
            tailnet: None,
        }
    }
}

/// The delegation record, `\<id>.json`: the shape from before purposes, strict, and never given a
/// key that release does not know, so it still reads what this one writes.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Enrollment {
    pub profile: String,
    pub route: EnrolledRoute,
    pub keys: String,
    pub workspace_id: String,
    pub principal_id: String,
    pub credential_id: String,
    pub enrolled_at: String,
    #[serde(default)]
    pub issued: bool,
    pub token_file: Option<String>,
    pub label: Option<String>,
}

impl Serialize for Enrollment {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("profile", &self.profile)?;
        map.serialize_entry("route", &self.route)?;
        map.serialize_entry("keys", &self.keys)?;
        map.serialize_entry("workspaceId", &self.workspace_id)?;
        map.serialize_entry("principalId", &self.principal_id)?;
        map.serialize_entry("credentialId", &self.credential_id)?;
        map.serialize_entry("enrolledAt", &self.enrolled_at)?;
        if self.issued {
            map.serialize_entry("issued", &true)?;
        }
        if let Some(value) = &self.token_file {
            map.serialize_entry("tokenFile", value)?;
        }
        if let Some(value) = &self.label {
            map.serialize_entry("label", value)?;
        }
        map.end()
    }
}

impl Enrollment {
    pub const VERSION: i64 = 1;
}

impl Enrollment {
    /// The fields without a default. The others have theirs.
    pub fn new(
        profile: String,
        route: EnrolledRoute,
        keys: String,
        workspace_id: String,
        principal_id: String,
        credential_id: String,
        enrolled_at: String,
    ) -> Self {
        Self {
            profile,
            route,
            keys,
            workspace_id,
            principal_id,
            credential_id,
            enrolled_at,
            issued: false,
            token_file: None,
            label: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issued {
    pub token: String,
    pub credential: IssuedCredential,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnrolledRouteJump {
    pub destination: String,
    pub ssh_port: Option<i64>,
}

impl EnrolledRouteJump {
    /// The fields without a default. The others have theirs.
    pub fn new(destination: String) -> Self {
        Self {
            destination,
            ssh_port: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteCredentialsItem {
    pub id: String,
    pub principal: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<String>,
}

impl RemoteCredentialsItem {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, principal: String) -> Self {
        Self {
            id,
            principal,
            label: None,
            revoked_at: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssuedCredential {
    pub id: String,
    pub principal: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<IssuedCredentialScope>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// The keys the schema does not name.
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

impl IssuedCredential {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, principal: String) -> Self {
        Self {
            id,
            principal,
            label: None,
            permissions: None,
            scope: None,
            expires_at: None,
            extra: IndexMap::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssuedCredentialScope {
    /// The keys the schema does not name.
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

/// `EnrolledRouteSchema`
pub static ENROLLED_ROUTE_SCHEMA: Schema = Schema::at(&super::GRAPH, 20);
/// `EnrollmentSchema`
pub static ENROLLMENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 28);
/// `RemoteCredentialsSchema`
pub static REMOTE_CREDENTIALS_SCHEMA: Schema = Schema::at(&super::GRAPH, 31);
/// `IssuedSchema`
pub static ISSUED_SCHEMA: Schema = Schema::at(&super::GRAPH, 39);
orrery_schema::parsed!(EnrolledRoute, ENROLLED_ROUTE_SCHEMA);
orrery_schema::parsed!(Enrollment, ENROLLMENT_SCHEMA);
orrery_schema::parsed!(Issued, ISSUED_SCHEMA);
