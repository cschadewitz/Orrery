//! The security audit trail: who did what to which thing, when, and how it ended.
//!
//! A record holds identifiers and outcomes, never payloads. Params are reduced to the ids in
//! `TARGET_KEYS` - a run, a workflow, a gate - so vars, notes, free-text answers, configuration
//! text and every credential stay out of it by construction rather than by redaction. A token
//! cannot appear because nothing that writes here is ever handed one: the transport passes the
//! credential *id*, which is public.
//!
//! Mutations and decisions are recorded with their outcome either way; every denial is
//! recorded, with an internal `reason` (an expired credential, an unknown method, a run outside
//! scope) that the caller was never told. The log is JSON lines, appended, owner-readable only.

use std::cell::RefCell;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{InFlight, Json, NodeResult as _, OrreryError, Promise, Result};
use serde::Serialize;

use crate::principal::{Principal, PrincipalKind};
use crate::private_file;
use orrery_model::ActorVia;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum AuditEvent {
    #[serde(rename = "authn.denied")]
    AuthnDenied,
    #[serde(rename = "authz.denied")]
    AuthzDenied,
    #[serde(rename = "operation")]
    Operation,
    #[serde(rename = "connection.closed")]
    ConnectionClosed,
    #[serde(rename = "session.opened")]
    SessionOpened,
    #[serde(rename = "session.closed")]
    SessionClosed,
    #[serde(rename = "signin.requested")]
    SigninRequested,
    #[serde(rename = "signin.ended")]
    SigninEnded,
    #[serde(rename = "secret.use")]
    SecretUse,
    #[serde(rename = "capability.use")]
    CapabilityUse,
    #[serde(rename = "judge.disclosure")]
    JudgeDisclosure,
    /// A peer participant operation refused by the run owner's live grant (#373).
    #[serde(rename = "peer.use")]
    PeerUse,
    /// A peer mailbox fact: a message admitted, refused or cancelled, a participant revoked (#375).
    #[serde(rename = "peer.mailbox")]
    PeerMailbox,
    /// A call made with a session capability token (#1855): its toolset, subject and outcome.
    #[serde(rename = "session.tool")]
    SessionTool,
    /// A session capability token issued, bound to a generation, or ended, with why (#1855).
    #[serde(rename = "session.token")]
    SessionToken,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AuditActor {
    pub principal: String,
    pub kind: PrincipalKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AuditTransport {
    Http,
    Socket,
    /// A browser session's request under `/dashboard/`.
    Dashboard,
    /// A decision the daemon makes for a run, not for a call (a secret use).
    Engine,
    /// A read the coordinator's gateway made on behalf of a thread's owner (#1881), or a call the
    /// daemon made as the approver of a coordinator action (#1885, with `via`).
    Coordinator,
    /// An act of the OS user's own CLI against the store, with no daemon between (#1934).
    Local,
    /// A call the daemon made for an `orrery` hook as the principal that trusted it (#1943, with
    /// `via: { hook, delivery }`).
    Hook,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AuditOutcome {
    Succeeded,
    Failed,
    Denied,
}

/// Identifiers by name.
pub type AuditTarget = IndexMap<String, String>;

/// One line of the log. Its fields are written in this order; the TypeScript writes them in the order
/// each caller built the record, and nothing reads the order.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AuditRecord {
    pub at: String,
    pub event: AuditEvent,
    pub transport: AuditTransport,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<AuditActor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<AuditTarget>,
    pub outcome: AuditOutcome,
    /// The wire error code for a failure or a denial.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// Why, in the daemon's own words - never sent to the caller.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The peer, or the client address a trusted proxy forwarded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    /// The route of a call the daemon made for an approved coordinator action (#1885): the thread and
    /// the action, and the mandate that decided it when one did (#1894). The actor is the person who
    /// approved it (for a mandate, its approver). Or an `orrery` hook's call (#1943): the hook's
    /// reference and the delivery; the actor trusted the hook. Identifiers only, like the rest.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<ActorVia>,
}

impl AuditRecord {
    /// A record with nothing but what every record has.
    pub fn new(at: String, event: AuditEvent, transport: AuditTransport, outcome: AuditOutcome) -> Self {
        AuditRecord {
            at,
            event,
            transport,
            outcome,
            ..AuditRecord::blank()
        }
    }

    /// The optional fields alone, for one whose first four are filled in after.
    pub(crate) fn blank() -> Self {
        AuditRecord {
            at: String::new(),
            event: AuditEvent::Operation,
            transport: AuditTransport::Engine,
            actor: None,
            operation: None,
            target: None,
            outcome: AuditOutcome::Failed,
            code: None,
            reason: None,
            remote: None,
            via: None,
        }
    }
}

pub trait AuditSink {
    fn record(&self, entry: AuditRecord);
}

/// The params worth naming in a record. Everything else in a call is payload.
const TARGET_KEYS: &[&str] = &[
    "runId",
    "workflowId",
    "id",
    "version",
    "requestId",
    "workItemId",
    "artifactId",
    "planId",
    "dependencyId",
    "decisionId",
    "riskId",
    "document",
    "agentId",
    "subscriptionId",
    "action",
    "enrollmentId",
    "pairingId",
    "bindingId",
    // Coordinator thread, turn, tool-call and action ids: opaque ids, never text (#1880, #1885).
    "threadId",
    "turnId",
    "callId",
    "actionId",
    // An agent-designed view (#1967): its id, never its title or spec.
    "viewId",
    // A comment on one (#1972): its id, never its text.
    "feedbackId",
    // Hooks (#1944): which hook, which delivery. Ids only.
    "hookRef",
    "deliveryId",
    // Evals (#2474): which experiment, of which suite.
    "experimentId",
    "suiteId",
    // The suite file a save writes (#2476): a name in `evals/`, never a path.
    "file",
];

/// The first `length` UTF-16 units of an id.
pub(crate) fn cut(text: &str, length: isize) -> String {
    orrery_js::string::slice(text, 0, Some(length))
}

/// What a record may name of a call's params, and `extra` ids beside them.
pub fn target_of(params: Option<&Json>, extra: &[(&str, &str)]) -> Option<AuditTarget> {
    let mut out = AuditTarget::new();
    if let Some(params) = params {
        // A file (#2534) is named by a ref, so the same ids in it count too.
        for named in [Some(params), params.get("ref")].into_iter().flatten() {
            for key in TARGET_KEYS {
                match named.get(key) {
                    Some(Json::String(value)) => out.insert((*key).to_owned(), cut(value, 200)),
                    Some(value @ Json::Number(_)) => {
                        out.insert((*key).to_owned(), cut(&orrery_js::json::stringify(value), 200))
                    }
                    _ => None,
                };
            }
        }
        // A standing-permission answer is recorded as such: which decision, never the answer text.
        if let Some(Json::String(decision)) = params.get("always").and_then(|always| always.get("decision")) {
            out.insert("always".to_owned(), decision.clone());
        }
    }
    for (key, value) in extra {
        out.insert((*key).to_owned(), cut(value, 200));
    }
    (!out.is_empty()).then_some(out)
}

pub fn actor_of(principal: &Principal) -> AuditActor {
    AuditActor {
        principal: principal.id.clone(),
        kind: principal.kind,
        credential: principal.credential_id.clone(),
    }
}

/// Collects records in memory. For tests, and for an embedder that ships them elsewhere.
#[derive(Default)]
pub struct MemoryAuditSink {
    pub records: RefCell<Vec<AuditRecord>>,
}

impl AuditSink for MemoryAuditSink {
    fn record(&self, entry: AuditRecord) {
        self.records.borrow_mut().push(entry);
    }
}

/// Appends to a JSON-lines file. The file is created owner-only up front, so a daemon that
/// cannot write its audit log fails at startup rather than discovering it on the first denial.
/// Appends after that are queued in order; a failed append is reported to `on_error` and the
/// next one is still attempted.
pub struct FileAuditSink {
    file: PathBuf,
    on_error: Rc<dyn Fn(&OrreryError)>,
    queue: RefCell<Promise<()>>,
}

impl FileAuditSink {
    pub fn new(file: impl Into<PathBuf>) -> Result<Self> {
        Self::reporting_to(file, |error| {
            // A closed standard error must not stop the daemon.
            let _ = writeln!(io::stderr(), "orrery: audit log write failed: {}", error.message());
        })
    }

    pub fn reporting_to(file: impl Into<PathBuf>, on_error: impl Fn(&OrreryError) + 'static) -> Result<Self> {
        let file = file.into();
        // Synchronous so the failure is the constructor's: see the type's comment.
        private_file::touch(&file)?;
        Ok(FileAuditSink {
            file,
            on_error: Rc::new(on_error),
            queue: RefCell::new(Promise::resolved(())),
        })
    }

    /// Creates the file's directory first, owner-only.
    pub async fn open(file: impl Into<PathBuf>) -> Result<Self> {
        let file = file.into();
        if let Some(parent) = file.parent() {
            private_file::create_dir(parent)?;
        }
        Self::new(file)
    }

    /// Resolves once every queued record has been appended.
    pub async fn flush(&self) {
        let queue = self.queue.borrow().clone();
        queue.await;
    }
}

impl AuditSink for FileAuditSink {
    fn record(&self, entry: AuditRecord) {
        let line = format!("{}\n", orrery_js::json::stringify(&entry));
        let before = self.queue.borrow().clone();
        let (file, on_error) = (self.file.clone(), self.on_error.clone());
        let in_flight = InFlight::new();
        *self.queue.borrow_mut() = Promise::spawn(async move {
            let _in_flight = in_flight;
            before.await;
            let written = tokio::task::spawn_blocking(move || append(&file, &line)).await;
            match written {
                Ok(Ok(())) => {}
                Ok(Err(error)) => on_error(&error),
                Err(stopped) => on_error(&OrreryError::foreign(stopped)),
            }
        });
    }
}

fn append(file: &Path, line: &str) -> Result<()> {
    private_file::open_append(file)?
        .write_all(line.as_bytes())
        .node_call("write")
}
