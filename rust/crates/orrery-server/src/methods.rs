//! The method table: one entry per protocol method, each with the schema its params are parsed with.
//! The transport is deliberately unaware of what any method does; adding a method is one entry here
//! plus its schemas in `packages/protocol`.
//!
//! What a daemon cannot answer is not in its table: `--read-only` has no `control`, so a control
//! call is an unknown method, not a method that refuses. "Absent" and "present but refusing" are
//! different promises, and a client that has to hide a button needs the first one.

use std::rc::Rc;

use orrery_auth::stand_in::{ParamsSchema, ZodError};
use orrery_auth::{Method, MethodTable};
use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result, json};
use orrery_js::json;
use orrery_protocol::handshake::{
    DaemonCapability, Deployment, FALLBACK_NOT_PREVIOUS_MAJOR, HELLO_METHOD, HelloParams, HelloResultIdentity,
    StoreStatus, announced_capabilities, deployment_for_reader, fallback_is_previous_major,
};
use orrery_protocol::legacy_wire::{LEGACY_VERSION_FIELD, VERSION_FIELD};
use orrery_protocol::version::{
    PROTOCOL_WINDOW, ProtocolVersion, ProtocolWindow, describe_protocol_refusal, is_compatible, negotiate_protocol,
};

/// What this daemon can answer from: the long-lived half of the TypeScript's `MethodContext`, whose
/// other half belongs to one call and is [`orrery_auth::MethodContext`]. An absent model leaves its
/// methods out of the table and out of `hello.methods`.
///
/// Each piece's model is a field here: `Option<Rc<Model>>`, under its TypeScript name. A crate that
/// makes whole tables (`templateMethods`, `dashboardMethods`, …) exports the function that makes one,
/// and `methods_for` puts it in its place.
pub struct MethodSources {
    /// The protocols this daemon answers `hello` in (#880). A test sets it to stand a daemon one major
    /// ahead of its clients.
    pub protocol_window: ProtocolWindow,
    pub identity: Option<HelloResultIdentity>,
    /// Orrery's own version, reported in `hello`.
    pub orrery_version: String,
    pub process_id: Option<u32>,
    pub store_dir: Option<String>,
    /// How this daemon was installed, reported in `hello`: the managed server updater that launched it
    /// (#879), or the container image it runs from (#1866, withheld below protocol 2.160).
    pub deployment: Option<Deployment>,
    /// The store's backend and the desktop app's SQLite switch (#339), reported in `hello`.
    pub store: Option<StoreStatus>,
    pub capabilities: Vec<DaemonCapability>,
}

impl MethodSources {
    pub fn new(orrery_version: impl Into<String>, capabilities: Vec<DaemonCapability>) -> Self {
        MethodSources {
            protocol_window: PROTOCOL_WINDOW,
            identity: None,
            orrery_version: orrery_version.into(),
            process_id: None,
            store_dir: None,
            deployment: None,
            store: None,
            capabilities,
        }
    }
}

/// What a daemon with these sources answers. `hello.methods` is this table's keys, so a method this
/// daemon will not answer is a method it does not advertise.
pub fn methods_for(sources: &Rc<MethodSources>) -> MethodTable {
    let mut table = MethodTable::new();
    table.insert(HELLO_METHOD.to_owned(), hello(sources.clone()));
    table
}

// ---------------------------------------------------------------- hello

/// `hello`: check the client's protocol version and describe this daemon.
fn hello(sources: Rc<MethodSources>) -> Method {
    let schema = refined::<HelloParams>(
        fallback_is_previous_major,
        json!(["fallback"]),
        FALLBACK_NOT_PREVIOUS_MAJOR,
    );
    Method::new(schema, move |params, _ctx| {
        let answer = answer_hello(&sources, params);
        async move { answer }
    })
}

fn answer_hello(sources: &Rc<MethodSources>, params: HelloParams) -> Result<Json> {
    // #880: the client's own version first, then the previous major it can fall back to. The daemon
    // answers in the highest protocol both sides share, inside its window.
    let window = &sources.protocol_window;
    let offered: Vec<ProtocolVersion> = [Some(params.protocol.clone()), params.fallback.clone()]
        .into_iter()
        .flatten()
        .collect();
    let Some((protocol, _)) = negotiate_protocol(&offered, window) else {
        let mut details = JsonObject::new();
        put(&mut details, "client", Some(&params.protocol));
        put(&mut details, "fallback", params.fallback.as_ref());
        put(&mut details, "daemon", Some(&window.current));
        put(&mut details, "previous", window.previous.as_ref());
        return Err(
            OrreryError::new(ErrorCode::NotSupported, describe_protocol_refusal(&offered, window))
                .with_details(details),
        );
    };
    // A container deployment (2.160) would fail an older client's whole parse (#1866). The daemon
    // answers in its own version, so the reader is the client's: the version it offered that the
    // answer is compatible with, which is the schema it parses the answer with.
    let reader = offered
        .iter()
        .find(|client| is_compatible(client, protocol))
        .unwrap_or(&params.protocol);
    let deployment = sources
        .deployment
        .as_ref()
        .and_then(|deployment| deployment_for_reader(deployment, reader));

    let mut hello = JsonObject::new();
    put(&mut hello, "protocol", Some(protocol));
    put(&mut hello, LEGACY_VERSION_FIELD, Some(&sources.orrery_version));
    put(&mut hello, VERSION_FIELD, Some(&sources.orrery_version));
    put(&mut hello, "processId", sources.process_id.as_ref());
    put(&mut hello, "identity", sources.identity.as_ref());
    put(
        &mut hello,
        "storeDir",
        sources.store_dir.as_ref().filter(|dir| !dir.is_empty()),
    );
    put(&mut hello, "deployment", deployment.as_ref());
    put(&mut hello, "store", sources.store.as_ref());
    put(&mut hello, "capabilities", Some(&capabilities(sources)));
    let methods = methods_for(sources);
    put(&mut hello, "methods", Some(&methods.keys().collect::<Vec<_>>()));
    Ok(Json::Object(hello))
}

/// `...(value === undefined ? {} : { [key]: value })`.
fn put(object: &mut JsonObject, key: &str, value: Option<&impl serde::Serialize>) {
    if let Some(value) = value {
        object.insert(key.to_owned(), json::to_value(value));
    }
}

/// Those a model brings, each from its own source, then the ones this daemon was started with.
fn capabilities(sources: &MethodSources) -> Vec<DaemonCapability> {
    use DaemonCapability as C;
    let from_models = |name: DaemonCapability| {
        name.as_str().starts_with("operator.")
            || matches!(
                name,
                C::RunsAdmit
                    | C::AdmissionsGet
                    | C::AdmissionsReconcile
                    | C::RunsContinue
                    | C::ContinuationsGet
                    | C::ContinuationsReconcile
                    | C::WorkflowsValidateInputs
                    | C::InputsLive
                    | C::InputsRevise
                    | C::InputsRevisionPending
                    | C::InputsReplaceRevision
            )
    };
    let given = sources.capabilities.iter().copied().filter(|name| !from_models(*name));
    announced_capabilities(given)
}

// ---------------------------------------------------------------- params until the schemas are here

/// `params` read as `T`. SCHEMA's generated schemas replace it, with Zod's own issues.
pub(crate) fn typed<T: serde::de::DeserializeOwned + serde::Serialize>() -> impl ParamsSchema {
    |value: &Json| {
        json::from_value::<T>(value.clone())
            .map(|parsed| json::to_value(&parsed))
            .map_err(|error| ZodError::custom(json!([]), &error.to_string()))
    }
}

/// [`typed`] with one `refine`.
pub(crate) fn refined<T: serde::de::DeserializeOwned + serde::Serialize>(
    check: fn(&Json) -> bool,
    path: Json,
    message: &'static str,
) -> impl ParamsSchema {
    move |value: &Json| {
        let parsed = typed::<T>().safe_parse(value)?;
        if check(&parsed) {
            Ok(parsed)
        } else {
            Err(ZodError::custom(path.clone(), message))
        }
    }
}
