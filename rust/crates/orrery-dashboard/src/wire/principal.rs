//! packages/daemon/src/auth/principal.ts, the part this crate reads.

use std::collections::BTreeSet;
use std::rc::Rc;

use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrincipalKind {
    Credential,
    Local,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Names {
    Every(Every),
    Only(Vec<String>),
}

/// `"*"`
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Every {
    #[serde(rename = "*")]
    All,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ScopedRuns {
    All,
    Owned,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ResourceScope {
    pub workflows: Names,
    pub runs: ScopedRuns,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plans: Option<Names>,
}

#[derive(Clone, Debug)]
pub struct Principal {
    pub id: String,
    pub kind: PrincipalKind,
    pub credential_id: Option<String>,
    pub permissions: BTreeSet<String>,
    pub scope: ResourceScope,
    /// The enrollment a device's credential is bound to.
    pub device: Option<Rc<str>>,
}

/// `holds(principal, permission)` for a permission that is not workspace-wide.
pub fn holds(principal: &Principal, permission: &str) -> bool {
    principal.device.is_none() && principal.permissions.contains(permission)
}
