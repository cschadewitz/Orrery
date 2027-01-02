//! Enrollment purposes (#2011): what the credential this daemon holds on a remote is for. From
//! packages/daemon/src/delegation/purposes.ts.
//!
//! A remote is enrolled once per purpose. Each purpose has its own enrollment record, its own
//! credential generation file and its own pending-revoke journal beside the config, so one is renewed or
//! revoked without touching another:
//!
//! | Purpose      | Record                  | Credential generation file             |
//! | ------------ | ----------------------- | -------------------------------------- |
//! | `delegation` | `<id>.json`             | `<id>.<credential id>.token`           |
//! | any other    | `<id>.<purpose>.json`   | `<id>.<purpose>.<credential id>.token` |
//!
//! The journal is always `<record>.pending-revoke`. What the purposes share is what says which machine
//! the remote is: the host-key pins (`<id>.known_hosts`, `.jump`), the configured route, and one
//! enrollment lock per remote (`<id>.json.lock`), because any enrollment may pin a key.
//!
//! `delegation` is the purpose that existed before purposes did (#883), and its files are written
//! exactly as they were: its record carries no purpose key and its schema is unchanged. A release from
//! before purposes therefore reads them, and never opens another purpose's files, so rolling back
//! leaves delegation working.
//!
//! `coordinator` (#1897) is a linked daemon's read-only credential for this workspace's coordinator.
//! Since #1898 (protocol 2.89) it is one of the protocol's purposes too: `remotes.enroll` takes it and
//! `remotes.list` shows it under `purposes`, both only with the experimental `coordinator` flag and the
//! incubating `coordinator-remote` flag on (#1908).

use orrery_auth::operations::operation;
use orrery_auth::principal::{Permission, PresetName};
use orrery_auth::{COORDINATOR_ACTION_PERMISSIONS, DASHBOARD_FLAG};
use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_core::features::feature_turn_on;
use orrery_js::{regexp, string};
use orrery_protocol::{
    CLIENT_PROTOCOL_WINDOW, HelloResult, OperatorDiscovery, OperatorScopeRuns, OperatorScopeWorkflows, daemon_relation,
    discovered_operations, discovered_permissions, format_protocol_version,
};

use crate::daemon_session::DELEGATION_METHODS;

/// What `remotes.enroll` names on the wire.
pub use orrery_protocol::RemoteEnrollmentPurpose as EnrollmentPurpose;

/// The purpose of an enrollment that names none: every record written before purposes.
pub const DEFAULT_PURPOSE: EnrollmentPurpose = EnrollmentPurpose::Delegation;

/// What a credential proved over the verified connection: the daemon's `hello` and discovery.
pub struct PurposeProof<'a> {
    pub hello: &'a HelloResult,
    pub discovery: &'a OperatorDiscovery,
    /// The workflows this configuration's agents delegate to the remote.
    pub workflows: &'a [String],
    /// Set for a credential enrollment issued: the principal it was issued to.
    pub issued_to: Option<&'a str>,
}

/// What `auth issue --json` on the remote said it issued, beyond the token.
pub struct IssuedGrants<'a> {
    pub permissions: Option<&'a [String]>,
    pub expires_at: Option<&'a str>,
    /// The grants a record may carry outside `permissions`, by key, when it holds any.
    pub extra: &'a [String],
}

pub struct PurposeSpec {
    /// The incubating flag the purpose is behind, when it has one: on this daemon, and on the remote that
    /// issues its preset.
    pub flag: Option<&'static str>,
    /// Other flags the purpose needs on this daemon, checked before `flag`.
    pub needs: &'static [&'static str],
    /// The purpose in a sentence: "delegation", "the dashboard".
    pub noun: &'static str,
    /// The preset the remote issues the credential from.
    pub preset: PresetName,
    /// Whether enrollment takes a credential a person saved or pasted. A purpose that does not is
    /// enrolled only with a credential the remote issues for it, checked as issued.
    pub takes_saved: bool,
    /// Whether running delegations bind the enrollment, so a re-enrollment waits for them.
    pub binds_delegations: bool,
    /// Whether an issued credential is scoped to the delegated workflows, and so needs one.
    pub scoped_to_workflows: bool,
    /// How long an issued credential lasts when no date is asked for. `None`: until revoked.
    pub lifetime_ms: Option<i64>,
    /// An issued credential this close to its expiry is replaced by the next enrollment.
    pub renew_within_ms: Option<i64>,
    /// Why what the remote says it issued is not what this purpose may hold, or `None`.
    pub issued: fn(&IssuedGrants<'_>) -> Option<String>,
    /// Why the proven credential does not fit the purpose, or `None`.
    pub authority: fn(&PurposeProof<'_>) -> Option<String>,
    /// Whether `auth issue` on the remote gets a `--permission` for each of the preset's.
    pub names_permissions: bool,
    /// Whether a credential on file is sent again only after the remote proves, without it, that it is
    /// the enrolled workspace (`POST /link/proof`, which only a daemon with the purpose's flag on
    /// answers).
    pub proves_workspace: bool,
    /// Whether the journal entry of an issue the remote refused outright is dropped.
    pub forgets_refused_issue: bool,
    /// Whether the issuing principal names this machine (`<purpose>-<machine>-<workspace id>`).
    pub principal_names_machine: bool,
}

const DAY: i64 = 24 * 60 * 60 * 1000;

impl PurposeSpec {
    /// Arguments `auth issue` on the remote gets beyond the preset (the coordinator's `--permission`s).
    pub fn issue_args(&self) -> Vec<String> {
        if !self.names_permissions {
            return Vec::new();
        }
        self.preset
            .permissions()
            .iter()
            .flat_map(|permission| ["--permission".to_owned(), permission.as_str().to_owned()])
            .collect()
    }
}

/// `PURPOSES[purpose]`.
pub fn purpose_spec(purpose: EnrollmentPurpose) -> &'static PurposeSpec {
    match purpose {
        EnrollmentPurpose::Delegation => &DELEGATION,
        EnrollmentPurpose::Dashboard => &DASHBOARD,
        EnrollmentPurpose::Coordinator => &COORDINATOR,
    }
}

static DELEGATION: PurposeSpec = PurposeSpec {
    flag: None,
    needs: &[],
    noun: "delegation",
    preset: PresetName::Client,
    takes_saved: true,
    binds_delegations: true,
    scoped_to_workflows: true,
    lifetime_ms: None,
    renew_within_ms: None,
    issued: |_| None,
    authority: delegation_authority,
    names_permissions: false,
    proves_workspace: false,
    forgets_refused_issue: false,
    principal_names_machine: false,
};

/// The hub's read-only credential on a member (#2011, experimental flag `daemon-dashboard`): the
/// `dashboard` preset, issued by the member during enrollment and never taken from a person, so the hub
/// cannot be handed a broader one. It expires, and enrolling again renews it.
static DASHBOARD: PurposeSpec = PurposeSpec {
    flag: Some(DASHBOARD_FLAG),
    needs: &[],
    noun: "the dashboard",
    preset: PresetName::Dashboard,
    takes_saved: false,
    binds_delegations: false,
    scoped_to_workflows: false,
    lifetime_ms: Some(90 * DAY),
    renew_within_ms: Some(30 * DAY),
    issued: dashboard_issued,
    authority: dashboard_authority,
    names_permissions: false,
    proves_workspace: true,
    forgets_refused_issue: true,
    principal_names_machine: true,
};

/// This workspace's coordinator reaching the remote as a linked daemon (#1897; the coordinator's remote
/// use, behind the incubating flag `coordinator-remote` until #1902 passes, #1908): the `coordinator`
/// preset narrowed by `--permission` to exactly its reads, issued by the remote during enrollment and
/// never taken from a person, for the principal `coordinator-<workspace id>`. It expires (#1898): 90
/// days from issue unless another date is asked for, and enrolling again within a week of that, or with
/// no recorded expiry, issues a new one and revokes the old.
static COORDINATOR: PurposeSpec = PurposeSpec {
    flag: Some("coordinator-remote"),
    needs: &["coordinator"],
    noun: "the coordinator",
    preset: PresetName::Coordinator,
    takes_saved: false,
    binds_delegations: false,
    scoped_to_workflows: false,
    lifetime_ms: Some(90 * DAY),
    renew_within_ms: Some(7 * DAY),
    issued: |_| None,
    authority: coordinator_authority,
    names_permissions: true,
    proves_workspace: false,
    forgets_refused_issue: false,
    principal_names_machine: false,
};

fn sorted<S: AsRef<str>>(items: &[S]) -> Vec<&str> {
    let mut items: Vec<&str> = items.iter().map(AsRef::as_ref).collect();
    items.sort_by(|a, b| string::compare(a, b));
    items
}

/// `items.join(", ") || none`
fn listed(items: &[&str], none: &str) -> String {
    if items.is_empty() {
        none.to_owned()
    } else {
        items.join(", ")
    }
}

/// What delegation needs of a credential: start runs there, within the delegated workflows.
fn delegation_authority(proof: &PurposeProof<'_>) -> Option<String> {
    let PurposeProof {
        hello,
        discovery,
        workflows,
        issued_to,
    } = *proof;
    if daemon_relation(&hello.protocol, &CLIENT_PROTOCOL_WINDOW).is_none() {
        return Some(format!(
            "it speaks protocol {}, which this daemon cannot delegate to",
            format_protocol_version(&hello.protocol)
        ));
    }
    let missing = missing_methods(hello);
    if !missing.is_empty() {
        return Some(format!("it does not answer {}", missing.join(", ")));
    }
    if !discovery.operations.iter().any(|method| method == "runs.admit") {
        return Some("the credential may not start runs there".to_owned());
    }
    let scope = &discovery.scope;
    if let Some(principal) = issued_to {
        // An issued credential is exactly what was asked for: this daemon's principal, its own runs, and
        // the delegated workflows, no more and no fewer.
        if discovery.principal_id != principal {
            return Some(format!("the credential answers for {}", discovery.principal_id));
        }
        if scope.runs != OperatorScopeRuns::Owned {
            return Some("the credential may see runs it did not start".to_owned());
        }
        let granted = match &scope.workflows {
            OperatorScopeWorkflows::All => vec!["*"],
            OperatorScopeWorkflows::List(workflows) => sorted(workflows),
        };
        if granted != sorted(workflows) {
            return Some(format!(
                "the credential is scoped to {}, not {}",
                listed(&granted, "no workflow"),
                workflows.join(", ")
            ));
        }
        return None;
    }
    let uncovered: Vec<&str> = match &scope.workflows {
        OperatorScopeWorkflows::All => Vec::new(),
        OperatorScopeWorkflows::List(granted) => workflows
            .iter()
            .filter(|workflow| !granted.contains(workflow))
            .map(String::as_str)
            .collect(),
    };
    if !uncovered.is_empty() {
        return Some(format!("the credential may not start {} there", uncovered.join(", ")));
    }
    None
}

/// The methods a delegation needs that the daemon does not say it answers.
pub(crate) fn missing_methods(hello: &HelloResult) -> Vec<&'static str> {
    let answered = hello.methods.as_deref().unwrap_or_default();
    DELEGATION_METHODS
        .iter()
        .copied()
        .filter(|method| !answered.iter().any(|answered| answered == method))
        .collect()
}

/// Whether a permission, by name, is one a hub's member credential may hold: the `dashboard` preset's,
/// all reads.
fn dashboard_read(permission: &str) -> bool {
    PresetName::Dashboard
        .permissions()
        .iter()
        .any(|read| read.as_str() == permission)
}

/// Whether this release knows `method` as something a read-only credential must not reach: a mutation or
/// a decision, or a method behind a permission outside the dashboard preset. A method this release does
/// not know is not judged here; the issued record's own permission list is.
fn beyond_dashboard_reads(method: &str) -> bool {
    operation(method).is_some_and(|spec| {
        spec.audit.is_some()
            || spec
                .permission
                .iter()
                .chain(spec.additional_permissions)
                .any(|permission| !dashboard_read(permission.as_str()))
    })
}

/// A hub's member credential (#2011) is read-only by what the member issued, not by what the hub asks of
/// it: every permission in the record `auth issue` printed is one of the `dashboard` preset's reads, it
/// carries no grant outside `permissions`, and it expires.
fn dashboard_issued(credential: &IssuedGrants<'_>) -> Option<String> {
    let Some(permissions) = credential.permissions else {
        return Some("the remote did not say what the credential may do".to_owned());
    };
    let beyond = beyond_dashboard(permissions);
    if !beyond.is_empty() {
        return Some(format!(
            "the credential holds {}, which a read-only credential must not",
            beyond.join(", ")
        ));
    }
    if !credential.extra.is_empty() {
        return Some(format!(
            "the credential carries {}, which a read-only credential must not",
            credential.extra.join(", ")
        ));
    }
    if credential.expires_at.and_then(orrery_js::date::parse).is_none() {
        return Some("the credential does not expire".to_owned());
    }
    None
}

fn beyond_dashboard(permissions: &[String]) -> Vec<&str> {
    permissions
        .iter()
        .map(String::as_str)
        .filter(|permission| !dashboard_read(permission))
        .collect()
}

fn dashboard_authority(proof: &PurposeProof<'_>) -> Option<String> {
    let PurposeProof { hello, discovery, .. } = *proof;
    if daemon_relation(&hello.protocol, &CLIENT_PROTOCOL_WINDOW).is_none() {
        return Some(format!(
            "it speaks protocol {}, which this daemon cannot read",
            format_protocol_version(&hello.protocol)
        ));
    }
    let Some(principal) = proof.issued_to else {
        return Some("it was not issued by this enrollment".to_owned());
    };
    if discovery.principal_id != principal {
        return Some(format!("the credential answers for {}", discovery.principal_id));
    }
    // What the daemon itself says the credential holds and may call, against what this release knows.
    let beyond = beyond_dashboard(discovered_permissions(discovery));
    if !beyond.is_empty() {
        return Some(format!("the credential holds {} there", beyond.join(", ")));
    }
    let writes: Vec<&str> = discovered_operations(discovery)
        .iter()
        .map(String::as_str)
        .filter(|method| beyond_dashboard_reads(method))
        .collect();
    if !writes.is_empty() {
        return Some(format!(
            "the credential may call {}{} there",
            writes[..writes.len().min(5)].join(", "),
            if writes.len() > 5 { " and more" } else { "" }
        ));
    }
    None
}

/// Whether a credential holding exactly the `coordinator` preset may call a method: whether it holds
/// every grant the method needs.
fn coordinator_preset_covers(method: &str, preset: &[Permission]) -> bool {
    operation(method).is_some_and(|spec| {
        spec.permission
            .iter()
            .chain(spec.additional_permissions)
            .all(|permission| preset.contains(permission))
    })
}

/// What a coordinator credential proved it may do on the remote (#1897), checked against the
/// `coordinator` preset as this release defines it: this daemon's principal, every workflow and run, the
/// remote's own reading of its permissions exactly the preset's, and no method it may call that the
/// preset does not cover here. A method this release does not know is not covered: an answer this daemon
/// cannot judge is refused, never assumed narrow. So a remote that would read the credential as broader
/// (an older or different release, a preset that differs there) is refused before the credential is
/// saved, and the journal revokes it. Only a credential this enrollment issued is ever one.
fn coordinator_authority(proof: &PurposeProof<'_>) -> Option<String> {
    let PurposeProof { hello, discovery, .. } = *proof;
    let Some(principal) = proof.issued_to else {
        return Some("a coordinator credential is only ever one this enrollment issued".to_owned());
    };
    if daemon_relation(&hello.protocol, &CLIENT_PROTOCOL_WINDOW).is_none() {
        return Some(format!(
            "it speaks protocol {}, which this daemon cannot reach",
            format_protocol_version(&hello.protocol)
        ));
    }
    if discovery.principal_id != principal {
        return Some(format!("the credential answers for {}", discovery.principal_id));
    }
    let scope = &discovery.scope;
    if scope.workflows != OperatorScopeWorkflows::All || scope.runs != OperatorScopeRuns::All {
        return Some("the credential is not scoped to every workflow and run, as the coordinator preset is".to_owned());
    }
    let preset = PresetName::Coordinator.permissions();
    let names: Vec<&str> = preset.iter().map(|permission| permission.as_str()).collect();
    let expected = sorted(&names);
    let mut read = sorted(discovered_permissions(discovery));
    read.dedup();
    // Named first: a write grant is what the remote must never hand the coordinator yet.
    let writes: Vec<&str> = read
        .iter()
        .copied()
        .filter(|name| {
            COORDINATOR_ACTION_PERMISSIONS
                .iter()
                .any(|action| action.as_str() == *name)
        })
        .collect();
    if !writes.is_empty() {
        return Some(format!(
            "the daemon there reads the credential as granting {}, and a coordinator credential is read-only until the remote can check an approved action itself",
            writes.join(", ")
        ));
    }
    if read != expected {
        return Some(format!(
            "the daemon there reads the credential as granting {}, not the coordinator preset ({})",
            listed(&read, "nothing"),
            expected.join(", ")
        ));
    }
    let operations = discovered_operations(discovery);
    let beyond: Vec<&str> = operations
        .iter()
        .map(String::as_str)
        .filter(|method| !coordinator_preset_covers(method, &preset))
        .collect();
    if !beyond.is_empty() {
        return Some(format!(
            "the credential may call {} there, beyond the coordinator preset",
            sorted(&beyond).join(", ")
        ));
    }
    if !operations.iter().any(|method| method == "runs.list") {
        return Some("the credential may not read runs there".to_owned());
    }
    None
}

/// The same check, for a credential already on file (#1898): the linked-daemon reach applies it to every
/// remote it calls, before each authenticated call, as enrollment applied it at issue.
pub fn check_coordinator_authority(
    hello: &HelloResult,
    discovery: &OperatorDiscovery,
    principal: &str,
) -> Option<String> {
    coordinator_authority(&PurposeProof {
        hello,
        discovery,
        workflows: &[],
        issued_to: Some(principal),
    })
}

/// A purpose's record file name for a remote. Delegation's is the one from before purposes.
pub fn purpose_record_name(remote_id: &str, purpose: EnrollmentPurpose) -> String {
    if purpose == DEFAULT_PURPOSE {
        format!("{remote_id}.json")
    } else {
        format!("{remote_id}.{purpose}.json")
    }
}

/// A credential generation's own file, beside its purpose's record.
pub fn purpose_token_file_name(remote_id: &str, credential_id: &str, purpose: EnrollmentPurpose) -> String {
    if purpose == DEFAULT_PURPOSE {
        format!("{remote_id}.{credential_id}.token")
    } else {
        format!("{remote_id}.{purpose}.{credential_id}.token")
    }
}

/// The principal a remote issues this daemon's credential to, per purpose. Delegation's is
/// `delegate-<workspace id>`, as ever, and the coordinator's `coordinator-<workspace id>` (#1897). The
/// dashboard's names the purpose, this machine and the workspace
/// (`dashboard-<hub name>-<workspace id>`), so the remote's owner can tell in `orrery auth list` which
/// daemon holds it and for what. At most 64 characters, and only what a principal name and a remote
/// command word both allow.
pub fn issuing_principal(purpose: EnrollmentPurpose, workspace_id: &str, machine_name: &str) -> String {
    if purpose == DEFAULT_PURPOSE {
        return format!("delegate-{workspace_id}");
    }
    if purpose_spec(purpose).principal_names_machine {
        let host = machine_name.split('.').next().unwrap_or_default();
        let label = regexp!("[^A-Za-z0-9-]+", "g").replace(host, "-");
        let label = label.trim_matches('-');
        let room = 64_usize.saturating_sub(purpose.as_str().len() + string::len(workspace_id) + 2);
        // Only ASCII is left, so a byte is a character.
        let name = label[..label.len().min(room)].trim_matches('-');
        if !name.is_empty() {
            return format!("{purpose}-{name}-{workspace_id}");
        }
    }
    format!("{purpose}-{workspace_id}")
}

/// The first flag a purpose needs that is off here (its `needs`, then its `flag`), or `None`.
pub fn purpose_flag_off(purpose: EnrollmentPurpose, enabled: impl Fn(&str) -> bool) -> Option<&'static str> {
    let spec = purpose_spec(purpose);
    spec.needs
        .iter()
        .chain(spec.flag.iter())
        .copied()
        .find(|flag| !enabled(flag))
}

/// Refuse a purpose whose flag is off, naming the flag. Nothing is read or sent before this.
pub fn assert_purpose_enabled(purpose: EnrollmentPurpose, enabled: impl Fn(&str) -> bool) -> Result<()> {
    match purpose_flag_off(purpose, enabled) {
        None => Ok(()),
        Some(flag) => Err(OrreryError::new(
            ErrorCode::ConfigInvalid,
            format!(
                "Enrolling a remote for {} needs {}",
                purpose_spec(purpose).noun,
                feature_turn_on(flag)
            ),
        )
        .with_details(json!({ "purpose": purpose, "flag": flag }))),
    }
}
