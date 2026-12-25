//! Peer collaboration in this daemon (#373, #375; experimental flag `peer-collaboration`), from
//! `serveDaemon` in packages/cli/src/commands/index.ts: the one peer service over the store's mailbox
//! journal, under each run owner's live `peers.use`, recovered before any run is driven again.

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_auth::EngineSource;
use orrery_auth::audit::AuditSink;
use orrery_auth::bootstrap::AuthDirectory;
use orrery_auth::peer_authority::{loopback_peer_authority, peer_audit_sink, peer_authority, peer_live_audit_sink};
use orrery_auth::principal::local_principal;
use orrery_auth::secret_use::CredentialAuthority;
use orrery_auth::session_tokens::{
    SessionTokenOptions, SessionTokenRevocation, SessionTokenStore, session_token_audit,
};
use orrery_base::{OrreryError, Result, json};
use orrery_core::features::feature_enabled;
use orrery_engine::orchestrator::{OperatorSteer, Orchestrator};
use orrery_guards::peer_tools::{PeerToolBinding, PeerToolHandlers};
use orrery_model::{PEER_COLLABORATION_FLAG, PeerBinding};
use orrery_peers::service::JournalPeerServiceOptions;
use orrery_peers::{PeerRuntime, PeerRuntimeOptions, PeerSeatKey, create_peer_runtime};
use orrery_protocol::session_tools::SessionToolsetName;
use orrery_protocol::{PeersSteerParams, PeersSteerResult, PeersSteerResultOutcome};
use orrery_run::live_delivery::LiveOutcome;
use orrery_run::orchestrator::Orchestrator as _;
use orrery_server::{PeerPrincipalSource, PeersSource, SessionRpcOptions};
use orrery_ui::peers_toolset::{
    PeerShimLauncherOptions, PeersToolsetOptions, peer_shim_launcher, peer_token_lifecycle, peers_toolset,
};

use crate::bootstrap::App;

/// The peer runtime of a daemon that may write, with the flag on.
pub struct Peers {
    runtime: PeerRuntime,
    /// Session capability tokens for the stdio shim (#1855): in memory, digests only; a participant's
    /// new generation or close revokes its tokens. Served on /session-rpc beside the peer tools. Each
    /// token's issue, binding and end is audited (`session.token`), by id, never its secret.
    tokens: Rc<SessionTokenStore>,
    /// This daemon's loopback URL once it listens, for the shim.
    address: Rc<RefCell<Option<String>>>,
    audit: Option<Rc<dyn AuditSink>>,
}

impl Peers {
    /// Not built with the flag off or on a read-only daemon; refused on a store that cannot keep a
    /// mailbox durably.
    pub async fn start(app: &App, auth_dir: Option<&AuthDirectory>, read_only: bool) -> Result<Option<Peers>> {
        if read_only || !feature_enabled(PEER_COLLABORATION_FLAG) {
            return Ok(None);
        }
        let audit = auth_dir.map(|auth_dir| auth_dir.audit.clone() as Rc<dyn AuditSink>);
        let tokens = Rc::new(SessionTokenStore::new(SessionTokenOptions {
            hooks: audit.clone().map(session_token_audit).unwrap_or_default(),
            ..SessionTokenOptions::default()
        }));
        let address = Rc::<RefCell<Option<String>>>::default();
        let Some(runtime) = create_peer_runtime(runtime_options(app, auth_dir, &tokens, &address)?)? else {
            return Ok(None);
        };
        app.remote_sessions.bridge_into(Rc::new(runtime.service.clone()));
        let recovered = runtime.start().await?;
        if recovered.swept > 0 || recovered.closed > 0 {
            app.logger.info(
                "peer mailboxes recovered",
                json!({ "scopes": recovered.scopes, "swept": recovered.swept, "closed": recovered.closed }),
            );
        }
        // Every attempt to reach a running turn, by a peer's steer or an operator's guidance (#1854).
        if let Some(audit) = &audit {
            app.orchestrator
                .peer_live_audit
                .set(Some(peer_live_audit_sink(audit.clone())));
        }
        Ok(Some(Peers {
            runtime,
            tokens,
            address,
            audit,
        }))
    }

    /// The operator reads and cancel, `peers.steer`, and a coordinator thread as a principal participant
    /// (#373, #377, #1854, #1890).
    pub fn source(&self, app: &App) -> PeersSource {
        let logger = app.logger.clone();
        let engine = app.orchestrator.clone();
        let generations = app.generations.clone();
        PeersSource {
            service: Rc::new(self.runtime.service.clone()),
            warn: Some(Rc::new(move |message| logger.warn(message, json!({})))),
            steer: Some(Rc::new(move |params, principal_id| {
                let engine = engine.clone();
                Box::pin(async move { steer(&engine, params, principal_id).await })
            })),
            // The daemon mounts it only with both flags on and a coordinator service; a group's bound is
            // the live configuration's.
            principals: Some(PeerPrincipalSource {
                group_bound: Some(Rc::new(move |group| {
                    let current = generations.current();
                    let collaboration = current.snapshot.config.collaboration.as_ref()?;
                    Some(collaboration.groups.get(group)?.max_participants)
                })),
            }),
        }
    }

    /// The stdio shim's toolset on /session-rpc (#1855).
    pub fn session_tools(&self) -> SessionRpcOptions {
        let (handled, turning) = (self.runtime.seam.clone(), self.runtime.seam.clone());
        let toolset = peers_toolset(PeersToolsetOptions {
            // The step session's own handlers, so a shim call is held to the node's limits and its
            // receipts settle at that session's turn end.
            handlers: Rc::new(move |binding| {
                let handlers = handled.handlers_of(seat(binding))?;
                Some(handlers as Rc<dyn PeerToolHandlers>)
            }),
            turn_id: Rc::new(move |binding| turning.turn_of(seat(binding))),
        });
        SessionRpcOptions {
            tokens: self.tokens.clone(),
            toolsets: IndexMap::from([(SessionToolsetName::Peers, toolset)]),
            audit: self.audit.clone(),
        }
    }

    /// The daemon listens. The shim reaches it on loopback only (#1855): a listener bound elsewhere gets
    /// none.
    pub fn listening(&self, endpoint: Option<String>) {
        self.address.replace(endpoint);
    }

    /// Before the server closes.
    pub async fn stop(&self) {
        self.runtime.stop().await;
    }

    /// After `stop`, once nothing opens a session any more.
    pub fn revoke_tokens(&self) {
        self.tokens.revoke_all(SessionTokenRevocation::DaemonStopped);
    }
}

fn seat(binding: &PeerToolBinding) -> PeerSeatKey<'_> {
    PeerSeatKey {
        participant_id: &binding.participant_id,
        generation: binding.generation,
        step_run_id: &binding.step_run_id,
    }
}

fn runtime_options(
    app: &App,
    auth_dir: Option<&AuthDirectory>,
    tokens: &Rc<SessionTokenStore>,
    address: &Rc<RefCell<Option<String>>>,
) -> Result<PeerRuntimeOptions> {
    let engine = app.orchestrator.clone();
    let authorize = match auth_dir {
        Some(auth_dir) => {
            let authority = CredentialAuthority::new(
                EngineSource::new(engine.clone()),
                auth_dir.ownership.clone(),
                auth_dir.credentials.clone(),
            );
            peer_authority(authority, Some(auth_dir.audit.clone()))
        }
        None => loopback_peer_authority(local_principal(), None)?,
    };
    let audit = auth_dir.map(|auth_dir| peer_audit_sink(auth_dir.audit.clone()));
    let on_lifecycle = peer_token_lifecycle(tokens.clone());
    // The stdio shim (#1855): `mcp --toolset peers` with a session token for the step's participant, for
    // an ACP agent without MCP over ACP. Offered to such an agent only where the session factory opts in
    // (`peer_stdio_fallback`): only on the owner's explicit `experimental: { peer-stdio-shim: true }`,
    // because the agent can read the token (docs/peer-collaboration.md, "The stdio shim's credential
    // boundary").
    let shim = peer_shim_launcher(PeerShimLauncherOptions {
        tokens: tokens.clone(),
        endpoint: {
            let address = address.clone();
            Rc::new(move || address.borrow().clone())
        },
        command: this_program()?,
        args: Vec::new(),
        // The shim checks the flag itself and reads no configuration (it starts in the agent's worktree),
        // so it is told the one feature it serves: this runtime exists only with it on.
        env: IndexMap::from([("ORRERY_EXPERIMENTAL".to_owned(), PEER_COLLABORATION_FLAG.to_owned())]),
    });
    let generations = app.generations.clone();
    let mut options = PeerRuntimeOptions::new(
        engine.clone(),
        Rc::new(move || generations.current().snapshot.config.collaboration.clone()),
    );
    options.service = Box::new(move |service: &mut JournalPeerServiceOptions| {
        service.authorize = Some(authorize);
        service.audit = audit;
        service.on_lifecycle = Some(on_lifecycle);
        // A message's artifact reference is handed over only to a run that may read it (#375).
        service.artifact_visible = Some(Rc::new(move |reference, viewer| {
            let engine = engine.clone();
            Box::pin(async move {
                let run_id = match &viewer.binding {
                    PeerBinding::Step(step) => Some(step.run_id.as_str()),
                    PeerBinding::Principal(_) => None,
                };
                let visible = engine.peer_artifact_visible(&reference.artifact_id, reference.run_id.as_deref(), run_id);
                Ok(visible.await)
            })
        }));
    });
    options.seam = Box::new(move |seam| seam.shim = Some(shim));
    let logger = app.logger.clone();
    options.on_error = Some(Rc::new(move |error, scope_id, _failures| {
        logger.warn("peer sweep failed", sweep_failure(error, scope_id));
    }));
    Ok(options)
}

fn sweep_failure(error: &OrreryError, scope_id: &str) -> orrery_base::Json {
    if scope_id.is_empty() {
        json!({ "error": error.message() })
    } else {
        json!({ "scopeId": scope_id, "error": error.message() })
    }
}

/// How this process starts the shim: this program again.
fn this_program() -> Result<String> {
    let program = orrery_sys::process::exec_path();
    program
        .map(str::to_owned)
        .ok_or_else(|| OrreryError::plain("Orrery cannot find its own program"))
}

/// An operator's guidance into a step's running turn.
async fn steer(engine: &Orchestrator, params: PeersSteerParams, principal_id: String) -> Result<PeersSteerResult> {
    let outcome = engine
        .peer_operator_steer(OperatorSteer {
            run_id: params.run_id,
            step_run_id: params.step_run_id,
            principal_id,
            text: params.text,
            signal: None,
        })
        .await?;
    let result = |outcome| PeersSteerResult {
        outcome,
        reason: None,
        code: None,
        uncertain: None,
    };
    Ok(match outcome {
        LiveOutcome::Steered { uncertain, .. } => PeersSteerResult {
            uncertain: uncertain.filter(|why| !why.is_empty()),
            ..result(PeersSteerResultOutcome::Steered)
        },
        LiveOutcome::QueuedForCheckpoint { reason, .. } => PeersSteerResult {
            reason: Some(reason),
            ..result(PeersSteerResultOutcome::QueuedForCheckpoint)
        },
        LiveOutcome::Refused(refusal) => PeersSteerResult {
            reason: Some(refusal.reason),
            code: Some(refusal.code.as_str().to_owned()),
            ..result(PeersSteerResultOutcome::Refused)
        },
    })
}
