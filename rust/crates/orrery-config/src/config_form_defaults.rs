//! The audited literal defaults the settings form may show (#1363).
//!
//! The form walker never reads a Zod default: the getter runs a factory default, and a literal
//! one shares the same getter, so the walker cannot tell them apart without executing it. This
//! table is the pure value source instead. Each entry is copied by hand from core's schema, keyed
//! by the walker's path spelling (`[]` for an array item; a union's branches share their parent's
//! path), and holds only a JSON literal. The test proves every entry still equals the schema's own
//! default and names a non-secret field, so a changed default or a reclassified field fails a test
//! rather than showing a stale or private value.
//!
//! A field not listed here keeps `{ state: "withheld" }`. Only add a field whose value can never
//! carry a credential; anything `config_form_visibility` withholds is refused by the walker even if
//! listed.

use orrery_base::{Json, json};

/// The audited default for `path`; `None` when the field is not listed.
pub fn audited_config_default(path: &str) -> Option<Json> {
    Some(match path {
        "storeDir" => json!(".orrery"),
        "admissionRetry.maxClaimsPerWorkspace" => json!(100_000),
        "admissionRetry.maxClaimsPerPrincipal" => json!(10_000),
        "hosts[].sshBinary" => json!("ssh"),
        "hosts[].connectTimeoutMs" => json!(20_000),
        "agents[].hostId" => json!("local"),
        "agents[].sessionMode" => json!("per-step"),
        "agents[].turnTimeoutMs" => json!(30 * 60_000),
        "agents[].cancelGraceMs" => json!(10_000),
        "workflows" => json!(["workflows/**/*.yaml", "workflows/**/*.yml"]),
        "templates" => json!(["templates/**/*.md"]),
        "program.workflow" => json!("program"),
        "program.itemWorkflow" => json!("ai-sdlc"),
        "workspace.hostId" => json!("local"),
        "workspace.baseBranch" => json!("main"),
        "workspace.branchPrefix" => json!("orrery/"),
        _ => return None,
    })
}

/// Every path that has one, for the test that compares them with the schema.
pub const AUDITED_CONFIG_DEFAULTS: &[&str] = &[
    "storeDir",
    "admissionRetry.maxClaimsPerWorkspace",
    "admissionRetry.maxClaimsPerPrincipal",
    "hosts[].sshBinary",
    "hosts[].connectTimeoutMs",
    "agents[].hostId",
    "agents[].sessionMode",
    "agents[].turnTimeoutMs",
    "agents[].cancelGraceMs",
    "workflows",
    "templates",
    "program.workflow",
    "program.itemWorkflow",
    "workspace.hostId",
    "workspace.baseBranch",
    "workspace.branchPrefix",
];
