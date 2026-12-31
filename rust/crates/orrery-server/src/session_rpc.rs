//! The session toolset endpoint (#1855): `POST /session-rpc`, the one place a session capability
//! token is taken. Table-driven: a token names its toolset, the toolset names its call method, and
//! `session.tools.list` lists its tools. Anything else (another method, a toolset this daemon does
//! not serve, a principal credential, a token that does not verify) is the same `AUTH_INVALID`.
//!
//! The transport rules are narrower than `/rpc`'s: a loopback peer only (a local agent, or one on
//! an SSH host through its tunnel) that is not a trusted proxy, no relay header, no `Origin`, the
//! token in `Authorization: Bearer` only, and a body of at most 64 KiB.
//!
//! Authority is checked for the whole call, not only at its start: the toolset runs under a signal
//! that aborts when the token is revoked, it is given `live` to check the same claims again at its
//! own durable writes (revocation by id and expiry included, which a signal alone does not see), and
//! its answer (result or error) is released only if the token is still live for the same claims
//! when the call returns. A provisional token (issued before its session opened, not bound to a
//! generation yet) lists tools and calls nothing. Otherwise the caller gets the same `AUTH_INVALID`
//! as for any token that does not verify, and nothing of the call's outcome.

use std::rc::Rc;

use orrery_auth::audit::{AuditEvent, AuditOutcome, AuditRecord, AuditSink, AuditTarget, AuditTransport};
use orrery_auth::errors::auth_invalid;
use orrery_auth::session_tokens::{SessionTokenClaims, SessionTokenStore, SessionToolset, SessionToolsets};
use orrery_auth::transport::{IncomingRequest, carries_relay_headers, is_loopback_address};
use orrery_base::{AbortSignal, Json, OrreryError, Result, json};
use orrery_js::json::{parse, to_value};
use orrery_protocol::envelope::{REQUEST_MESSAGE_SCHEMA, RequestId, RequestMessage, ResponseMessage};
use orrery_protocol::generated::session_tools::{
    SESSION_TOOL_CALL_PARAMS_SCHEMA, SESSION_TOOLS_LIST_METHOD, SESSION_TOOLS_LIST_PARAMS_SCHEMA, SessionToolCallParams,
};
use orrery_protocol::{ProtocolFault, ProtocolOnlyErrorCode, protocol_error};

use crate::server::dispatch::{client_error, fail, fail_unasked, succeed};

/// What a daemon needs to take session tokens.
#[derive(Clone)]
pub struct SessionRpcOptions {
    pub tokens: Rc<SessionTokenStore>,
    pub toolsets: SessionToolsets,
    pub audit: Option<Rc<dyn AuditSink>>,
}

pub const SESSION_RPC_MAX_BODY: usize = 64 * 1024;

pub struct SessionRpcAnswer {
    pub status: u16,
    pub body: ResponseMessage,
}

const AUTH_INVALID: &str = "AUTH_INVALID";

fn invalid(id: RequestId) -> SessionRpcAnswer {
    SessionRpcAnswer {
        status: 401,
        body: fail(id, client_error(&auth_invalid())),
    }
}

fn invalid_unasked() -> SessionRpcAnswer {
    invalid(RequestId::Number(0))
}

fn malformed(status: u16, message: &str) -> SessionRpcAnswer {
    let error = protocol_error(ProtocolOnlyErrorCode::ProtocolMessage, message, None);
    SessionRpcAnswer {
        status,
        body: fail_unasked(error),
    }
}

/// How a session request reached this daemon.
#[derive(Clone, Copy, Debug, Default)]
pub struct SessionRoute {
    pub via_ingress: bool,
    pub via_trusted_proxy: bool,
}

/// Refuse on headers alone, before the body is read. `None`: go on and read it. The token is for a
/// process on this machine, so the request must not have been relayed: the tailnet ingress, a peer that
/// is a trusted proxy (a reverse proxy on loopback relays requests from elsewhere), and any relay or
/// client-address header are refused like a non-loopback peer.
pub fn session_rpc_refusal(request: &IncomingRequest, route: SessionRoute) -> Option<SessionRpcAnswer> {
    let refused = route.via_ingress
        || route.via_trusted_proxy
        || !is_loopback_address(request.remote_address.as_deref())
        || carries_relay_headers(request)
        || request.header("origin").is_some()
        || request.url.contains(['?', '#']);
    refused.then(invalid_unasked)
}

/// The bearer token of a session request, or `None`.
pub fn session_bearer(request: &IncomingRequest) -> Option<&str> {
    let header = orrery_js::string::trim(request.header("authorization")?);
    let token = header.strip_prefix("Bearer ")?;
    let whole = !token.is_empty() && !token.contains(|c| c == ',' || orrery_js::string::is_space(c));
    whole.then_some(token)
}

/// Who called with which token, for the audit log.
struct Audit<'a>(&'a SessionRpcOptions);

#[derive(Default)]
struct Outcome {
    code: Option<String>,
    reason: Option<&'static str>,
    operation: Option<String>,
}

impl Outcome {
    fn denied(reason: &'static str) -> (AuditOutcome, Self) {
        let outcome = Outcome {
            code: Some(AUTH_INVALID.to_owned()),
            reason: Some(reason),
            ..Outcome::default()
        };
        (AuditOutcome::Denied, outcome)
    }
}

impl Audit<'_> {
    fn record(&self, claims: Option<&SessionTokenClaims>, (outcome, extra): (AuditOutcome, Outcome)) {
        let Some(audit) = &self.0.audit else { return };
        let target = claims.map(|claims| {
            let ids = [
                ("tokenId", claims.token_id.as_str()),
                ("toolset", claims.toolset.as_str()),
                ("subject", &claims.subject.id),
            ];
            ids.map(|(name, id)| (name.to_owned(), id.to_owned()))
                .into_iter()
                .collect::<AuditTarget>()
        });
        audit.record(AuditRecord {
            target,
            operation: extra.operation,
            code: extra.code,
            reason: extra.reason.map(str::to_owned),
            ..AuditRecord::new(
                orrery_js::date::now_iso(),
                AuditEvent::SessionTool,
                AuditTransport::Http,
                outcome,
            )
        });
    }
}

/// What one request does with its toolset.
enum Asked {
    /// The tools were listed.
    Listed(Json),
    /// A tool was called: its answer, and how that is recorded.
    Called(Json, (AuditOutcome, Outcome)),
    /// A method outside the token's toolset, or a call on a token not bound yet.
    Outside,
}

fn invalid_params() -> OrreryError {
    ProtocolFault::new(ProtocolOnlyErrorCode::ProtocolMessage, "invalid params").into()
}

async fn ask(
    toolset: &dyn SessionToolset,
    claims: &SessionTokenClaims,
    request: &RequestMessage,
    signal: &AbortSignal,
    live: Rc<dyn Fn() -> bool>,
) -> Result<Asked> {
    if request.method == SESSION_TOOLS_LIST_METHOD {
        let params = request.params.clone().filter(|params| !params.is_null());
        if !SESSION_TOOLS_LIST_PARAMS_SCHEMA.accepts(&params.unwrap_or_else(|| json!({}))) {
            return Err(invalid_params());
        }
        let tools = toolset.list(claims, signal).await?;
        return Ok(Asked::Listed(json!({ "tools": to_value(&tools) })));
    }
    if request.method != claims.toolset.call_method() || claims.provisional {
        return Ok(Asked::Outside);
    }
    let params = request.params.as_ref().ok_or_else(invalid_params)?;
    let params: SessionToolCallParams = SESSION_TOOL_CALL_PARAMS_SCHEMA
        .read(params)
        .map_err(|_| invalid_params())?;
    let operation = format!("{}.{}", claims.toolset.as_str(), params.tool);
    let result = toolset.call(claims, params, signal, live).await?;
    let outcome = if result.is_error {
        AuditOutcome::Failed
    } else {
        AuditOutcome::Succeeded
    };
    let recorded = Outcome {
        operation: Some(operation),
        ..Outcome::default()
    };
    Ok(Asked::Called(to_value(&result), (outcome, recorded)))
}

/// Answer one session request. `signal` aborts when the request ends.
pub async fn session_rpc(
    presented: Option<&str>,
    body: &str,
    options: &SessionRpcOptions,
    signal: &AbortSignal,
) -> SessionRpcAnswer {
    let audit = Audit(options);
    let Some(token) = presented.filter(|token| SessionTokenStore::looks_like(token)) else {
        let reason = if presented.is_some() {
            "not-a-session-token"
        } else {
            "missing"
        };
        audit.record(None, Outcome::denied(reason));
        return invalid_unasked();
    };
    // A provisional token (its session still opening) is taken here for listing tools only.
    let Ok(claims) = options.tokens.identify(token, true) else {
        audit.record(None, Outcome::denied("token-invalid"));
        return invalid_unasked();
    };
    let Some(toolset) = options.toolsets.get(&claims.toolset).cloned() else {
        audit.record(Some(&claims), Outcome::denied("toolset-not-served"));
        return invalid_unasked();
    };
    if body.len() > SESSION_RPC_MAX_BODY {
        return malformed(413, "too large");
    }
    let request = parse(body)
        .ok()
        .and_then(|body| REQUEST_MESSAGE_SCHEMA.read::<RequestMessage>(&body).ok());
    let Some(request) = request else {
        return malformed(400, "not a request");
    };
    let id = request.id.clone();
    let fence = options.tokens.fence(&claims.token_id);
    let call_signal = AbortSignal::any([signal, fence.signal()]);
    let live: Rc<dyn Fn() -> bool> = {
        let (signal, tokens, claims) = (call_signal.clone(), options.tokens.clone(), claims.clone());
        Rc::new(move || !signal.aborted() && tokens.is_live(&claims))
    };
    let asked = ask(&*toolset, &claims, &request, &call_signal, live).await;
    drop(fence);
    let mut listed = false;
    let (answer, outcome) = match asked {
        Ok(Asked::Listed(tools)) => {
            listed = true;
            (succeed(id.clone(), tools), None)
        }
        Ok(Asked::Called(result, outcome)) => (succeed(id.clone(), result), Some(outcome)),
        Ok(Asked::Outside) => {
            // A method outside the token's toolset, or a call on a token not bound yet: as if it were
            // unknown.
            let reason = if claims.provisional {
                "token-not-bound"
            } else {
                "method-outside-toolset"
            };
            audit.record(Some(&claims), Outcome::denied(reason));
            return invalid(id);
        }
        Err(error) => {
            let code = match ProtocolFault::of(&error) {
                Some(fault) => fault.code.as_str().to_owned(),
                None => error.code().as_str().to_owned(),
            };
            let failed = Outcome {
                code: Some(code),
                ..Outcome::default()
            };
            (
                fail(id.clone(), client_error(&error)),
                Some((AuditOutcome::Failed, failed)),
            )
        }
    };
    // The token was revoked, its subject moved on, or it expired while the call ran: release nothing.
    if !options.tokens.is_live(&claims) {
        audit.record(Some(&claims), Outcome::denied("revoked-in-flight"));
        return invalid(id);
    }
    if let Some(outcome) = outcome {
        audit.record(Some(&claims), outcome);
    }
    // A process holding the token listed the tools here: readiness the launching session may act on.
    // It says nothing of which process that was.
    if listed {
        options.tokens.mark_served(&claims.token_id);
    }
    SessionRpcAnswer {
        status: 200,
        body: answer,
    }
}
