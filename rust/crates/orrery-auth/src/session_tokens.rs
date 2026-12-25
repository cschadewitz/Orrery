//! Session capability tokens (#1855; ADR 0013 "The stdio shim"): what lets a stdio MCP server
//! launched beside an agent (`orrery mcp --toolset <name>`) make one subject's tool calls and
//! nothing else. Generic: a peer participant is one subject kind; a coordinator session is another.
//!
//! A token is not a principal credential, and an agent still holds none:
//! - Bound to one subject (kind, id and generation) and one toolset. A subject's new generation
//!   revokes its older tokens; the subject's end revokes them all.
//! - Taken only on `SESSION_RPC_PATH`, from a loopback peer, for its toolset's methods. Any other
//!   use, and any token that is unknown, expired, revoked or for another toolset, is the same
//!   `AUTH_INVALID` with the same text, so a token reveals nothing about another.
//! - Short-lived (`SESSION_TOKEN_TTL_MS`), renewable while its subject lives.
//! - Handed to the stdio server by environment variable or an inherited file descriptor, never
//!   written to the workspace. This store keeps only the secret's digest, in memory: a daemon
//!   restart ends every token, as it ends the sessions that held them.
//! - Grants nothing by itself: every call still runs every check its toolset makes (for peers, the
//!   run owner's live `peers.use`, the participant's grant and generation).
//! - May be issued provisional (`pending`), before its subject's generation exists: until `bind`
//!   names the generation its subject actually took, it lists its toolset's tools (so the stdio
//!   server can start, and be seen to, while its session opens) and does nothing else, and it is
//!   revoked like any other. So a token handed to a process before a session opens speaks for exactly
//!   the generation that session was given, never one predicted from a snapshot.
//! - Holds for the whole of a call, not only its start: a call in flight runs under a `fence` whose
//!   signal aborts when the token is revoked, and its answer is released only if `is_live` still
//!   holds for the same claims when it is ready.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::clock::iso_from_ms;
use orrery_base::{AbortController, AbortSignal, Clock, OrreryError, Result, system_clock};
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_js::buffer::to_base64url;
use orrery_protocol::generated::session_tools::{
    SESSION_TOKEN_PREFIX, SessionToolCallParams, SessionToolCallResult, SessionToolDefinition,
};
use orrery_protocol::session_tools::SessionToolsetName;
use orrery_sys::crypto::{random_bytes, sha256};
use subtle::ConstantTimeEq as _;
use tokio::sync::oneshot;
use tokio::time::Instant;

use crate::audit::{AuditEvent, AuditOutcome, AuditRecord, AuditSink, AuditTarget, AuditTransport};
use crate::errors::auth_invalid;

/// How long one token lives before it must be renewed.
pub const SESSION_TOKEN_TTL_MS: i64 = 10 * 60_000;
/// The most tokens one store holds at once: a bound, not a quota anyone should reach.
pub const SESSION_TOKENS_MAX: usize = 4_096;

/// Whom a token speaks for. Attributes are ids for the toolset (a participant's scope and step run).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionSubject {
    pub kind: String,
    pub id: String,
    /// The subject's generation; 0 on a provisional token, until `bind` names it.
    pub generation: i64,
    pub attributes: Option<IndexMap<String, String>>,
}

/// Why a token stopped working, for the audit log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionTokenRevocation {
    GenerationAdvanced,
    SubjectEnded,
    Expired,
    OwnerRevoked,
    DaemonStopped,
}

impl SessionTokenRevocation {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GenerationAdvanced => "generation-advanced",
            Self::SubjectEnded => "subject-ended",
            Self::Expired => "expired",
            Self::OwnerRevoked => "owner-revoked",
            Self::DaemonStopped => "daemon-stopped",
        }
    }
}

/// What the store keeps about a token it issued. Never the secret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionTokenClaims {
    pub token_id: String,
    pub toolset: SessionToolsetName,
    pub subject: SessionSubject,
    /// ISO 8601.
    pub issued_at: String,
    /// ISO 8601.
    pub expires_at: String,
    /// Issued before its subject's generation was known, and not bound yet: it may only list tools.
    pub provisional: bool,
}

#[derive(Clone)]
pub struct SessionTokenIssue {
    pub claims: SessionTokenClaims,
    /// For the stdio server's environment or file descriptor, and nowhere else. Never logged.
    pub secret: String,
}

impl fmt::Debug for SessionTokenIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionTokenIssue")
            .field("claims", &self.claims)
            .finish_non_exhaustive()
    }
}

struct Held {
    claims: SessionTokenClaims,
    digest: [u8; 32],
    expires_at: i64,
}

#[derive(Default)]
struct State {
    /// In the order they were issued. `claims.provisional` says that a token is not bound yet.
    tokens: IndexMap<String, Held>,
    /// The calls in flight on each token, aborted when it is revoked.
    fences: HashMap<String, IndexMap<u64, AbortController>>,
    next_fence: u64,
    /// Tokens whose stdio server listed its tools, and who waits to hear it did.
    served: HashSet<String>,
    served_waiters: HashMap<String, Vec<oneshot::Sender<bool>>>,
}

pub type OnClaims = Rc<dyn Fn(&SessionTokenClaims)>;
pub type OnRevoke = Rc<dyn Fn(&SessionTokenClaims, SessionTokenRevocation)>;

/// Who hears about a token, for the audit log. They get its claims, never the secret.
#[derive(Clone, Default)]
pub struct SessionTokenHooks {
    /// A token was issued, provisional or not.
    pub on_issue: Option<OnClaims>,
    /// A provisional token was bound to its subject's generation.
    pub on_bind: Option<OnClaims>,
    /// A token was revoked or expired.
    pub on_revoke: Option<OnRevoke>,
}

pub struct SessionTokenOptions {
    pub clock: Rc<dyn Clock>,
    pub ttl_ms: i64,
    pub hooks: SessionTokenHooks,
}

impl Default for SessionTokenOptions {
    fn default() -> Self {
        SessionTokenOptions {
            clock: system_clock(),
            ttl_ms: SESSION_TOKEN_TTL_MS,
            hooks: SessionTokenHooks::default(),
        }
    }
}

/// What `issue` is given.
#[derive(Clone, Debug)]
pub struct SessionTokenRequest {
    pub toolset: SessionToolsetName,
    pub subject: SessionSubject,
    /// A provisional token, whose subject's generation is not known yet (give 0); it is refused
    /// everywhere until `bind`.
    pub pending: bool,
}

/// Whose tokens `revoke_subject` ends, and why.
#[derive(Clone, Copy, Debug)]
pub struct SubjectRevocation<'a> {
    pub kind: &'a str,
    pub id: &'a str,
    /// Only those of a lower generation.
    pub below: Option<i64>,
    pub reason: SessionTokenRevocation,
}

/// The largest whole number a JavaScript number holds exactly.
const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

fn valid_generation(generation: i64) -> bool {
    (1..=MAX_SAFE_INTEGER).contains(&generation)
}

fn is_token_id(text: &str) -> bool {
    text.strip_prefix("stk_").is_some_and(|ulid| {
        ulid.len() == 26
            && ulid
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'H' | b'J' | b'K' | b'M' | b'N' | b'P'..=b'T' | b'V'..=b'Z'))
    })
}

/// The one refusal for any token that does not verify, whatever the reason.
pub fn session_token_invalid() -> OrreryError {
    auth_invalid()
}

/// One call in flight on a token. Its signal aborts when the token is revoked. The call ends with this
/// value.
pub struct SessionFence {
    signal: AbortSignal,
    held: Option<(Rc<RefCell<State>>, String, u64)>,
}

impl SessionFence {
    pub fn signal(&self) -> &AbortSignal {
        &self.signal
    }
}

impl Drop for SessionFence {
    fn drop(&mut self) {
        let Some((state, token_id, key)) = self.held.take() else {
            return;
        };
        let mut state = state.borrow_mut();
        if let Some(calls) = state.fences.get_mut(&token_id) {
            calls.shift_remove(&key);
            if calls.is_empty() {
                state.fences.remove(&token_id);
            }
        }
    }
}

pub struct SessionTokenStore {
    state: Rc<RefCell<State>>,
    clock: Rc<dyn Clock>,
    /// How long a token lives from its issue or last renewal.
    ttl_ms: i64,
    hooks: SessionTokenHooks,
}

impl Default for SessionTokenStore {
    fn default() -> Self {
        SessionTokenStore::new(SessionTokenOptions::default())
    }
}

impl SessionTokenStore {
    pub fn new(options: SessionTokenOptions) -> Self {
        SessionTokenStore {
            state: Rc::default(),
            clock: options.clock,
            ttl_ms: options.ttl_ms,
            hooks: options.hooks,
        }
    }

    pub fn ttl_ms(&self) -> i64 {
        self.ttl_ms
    }

    /// Issue a token for `subject` on `toolset`. Refuses a subject kind the toolset does not serve.
    pub fn issue(&self, input: SessionTokenRequest) -> Result<SessionTokenIssue> {
        let SessionTokenRequest {
            toolset,
            subject,
            pending,
        } = input;
        if toolset.subject_kind() != subject.kind {
            return Err(OrreryError::plain(format!(
                "toolset {} does not serve subject kind {}",
                toolset.as_str(),
                subject.kind
            )));
        }
        if pending && subject.generation != 0 {
            return Err(OrreryError::plain(
                "a provisional session token's subject has no generation yet (0)",
            ));
        }
        if !pending && !valid_generation(subject.generation) {
            return Err(OrreryError::plain(
                "a session token's subject needs a generation of 1 or more",
            ));
        }
        self.purge();
        if self.state.borrow().tokens.len() >= SESSION_TOKENS_MAX {
            return Err(OrreryError::plain("too many session tokens are live"));
        }
        let now = self.clock.now();
        let token_id = new_id_at(IdPrefix::SessionToken, u64::try_from(now).unwrap_or_default());
        let secret = format!(
            "{SESSION_TOKEN_PREFIX}.{token_id}.{}",
            to_base64url(&random_bytes::<32>())
        );
        let expires_at = now + self.ttl_ms;
        let claims = SessionTokenClaims {
            token_id: token_id.clone(),
            toolset,
            subject,
            issued_at: iso_from_ms(now),
            expires_at: iso_from_ms(expires_at),
            provisional: pending,
        };
        let held = Held {
            claims: claims.clone(),
            digest: sha256(&secret),
            expires_at,
        };
        self.state.borrow_mut().tokens.insert(token_id, held);
        if let Some(on_issue) = &self.hooks.on_issue {
            on_issue(&claims);
        }
        Ok(SessionTokenIssue { claims, secret })
    }

    /// Bind a provisional token to the generation its subject took. Returns the live claims, or
    /// `None` when the token is gone (revoked or expired meanwhile), or was bound already.
    pub fn bind(&self, token_id: &str, generation: i64) -> Result<Option<SessionTokenClaims>> {
        if !valid_generation(generation) {
            return Err(OrreryError::plain(
                "a session token's subject needs a generation of 1 or more",
            ));
        }
        if self.peek(token_id, |held| held.claims.provisional) != Some(true) || !self.still_valid(token_id) {
            return Ok(None);
        }
        let claims = self.change(token_id, |held| {
            held.claims.provisional = false;
            held.claims.subject.generation = generation;
        });
        if let (Some(on_bind), Some(claims)) = (&self.hooks.on_bind, &claims) {
            on_bind(claims);
        }
        Ok(claims)
    }

    /// Whether `presented` looks like a session token at all (and so is never a principal credential).
    pub fn looks_like(presented: &str) -> bool {
        presented
            .strip_prefix(SESSION_TOKEN_PREFIX)
            .is_some_and(|rest| rest.starts_with('.'))
    }

    /// The claims of a live token for `toolset`, or `AUTH_INVALID`. A provisional token verifies only
    /// where the caller says it may (`provisional`: listing tools), and its claims say so.
    pub fn verify(
        &self,
        presented: &str,
        toolset: SessionToolsetName,
        provisional: bool,
    ) -> Result<SessionTokenClaims> {
        let mut parts = presented.split('.');
        let (Some(SESSION_TOKEN_PREFIX), Some(token_id), Some(secret), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(session_token_invalid());
        };
        if secret.is_empty() || !is_token_id(token_id) {
            return Err(session_token_invalid());
        }
        let presented = sha256(presented);
        let matches = self.peek(token_id, |held| bool::from(presented.ct_eq(&held.digest)));
        if matches != Some(true) || !self.still_valid(token_id) {
            return Err(session_token_invalid());
        }
        self.peek(token_id, |held| held.claims.clone())
            .filter(|claims| (provisional || !claims.provisional) && claims.toolset == toolset)
            .ok_or_else(session_token_invalid)
    }

    /// The claims of a live token, whichever its toolset, or `AUTH_INVALID`: to find which toolset it
    /// is for.
    pub fn identify(&self, presented: &str, provisional: bool) -> Result<SessionTokenClaims> {
        let token_id = presented.split('.').nth(1).unwrap_or_default();
        let toolset = self.peek(token_id, |held| held.claims.toolset);
        self.verify(presented, toolset.ok_or_else(session_token_invalid)?, provisional)
    }

    /// A bearer-authenticated listing was made with the token: some process holding it reached this
    /// daemon's endpoint and listed the toolset's tools. Evidence of readiness only: it does not say
    /// which process made the call (the shim, or anything else the token was visible to), nor that the
    /// shim is isolated. Resolves whoever waits in `when_served`.
    pub fn mark_served(&self, token_id: &str) {
        let mut state = self.state.borrow_mut();
        if !state.tokens.contains_key(token_id) || !state.served.insert(token_id.to_owned()) {
            return;
        }
        for waiter in state.served_waiters.remove(token_id).unwrap_or_default() {
            // Nobody hears it when the wait was given up.
            let _ = waiter.send(true);
        }
    }

    /// Whether a bearer-authenticated listing was made with the token (`mark_served`): true at once if
    /// one was, otherwise as soon as one is; false after `timeout`, or when the token is revoked. The
    /// wait begins with the call. Readiness, not the identity of the process that listed.
    pub fn when_served(&self, token_id: &str, timeout: Duration) -> impl Future<Output = bool> + use<> {
        let mut state = self.state.borrow_mut();
        let known = if state.served.contains(token_id) {
            Some(true)
        } else if state.tokens.contains_key(token_id) {
            None
        } else {
            Some(false)
        };
        let waiting = known.is_none().then(|| {
            let (waiter, heard) = oneshot::channel();
            let waiters = state.served_waiters.entry(token_id.to_owned()).or_default();
            // Those that were given up.
            waiters.retain(|waiter| !waiter.is_closed());
            waiters.push(waiter);
            heard
        });
        let deadline = Instant::now() + timeout;
        async move {
            let Some(heard) = waiting else {
                return known.unwrap_or(false);
            };
            tokio::time::timeout_at(deadline, heard)
                .await
                .is_ok_and(|heard| heard.unwrap_or(false))
        }
    }

    /// Whether the token `claims` came from is still live for the same subject, generation and
    /// toolset: checked again before a call's answer is released, since a call can outlive the token.
    pub fn is_live(&self, claims: &SessionTokenClaims) -> bool {
        // A provisional token is live (for listing tools) only while it is still provisional.
        if self.peek(&claims.token_id, |held| held.claims.provisional) != Some(claims.provisional)
            || !self.still_valid(&claims.token_id)
        {
            return false;
        }
        self.peek(&claims.token_id, |held| {
            let (a, b) = (&held.claims.subject, &claims.subject);
            held.claims.toolset == claims.toolset && a.kind == b.kind && a.id == b.id && a.generation == b.generation
        }) == Some(true)
    }

    /// A fence for one call in flight on a token: its signal aborts when the token is revoked (its
    /// subject moved on or ended, or it was revoked by id), so a long call such as a wait stops
    /// rather than going on for a session whose authority ended. Already aborted for a token that is
    /// gone. Drop it when the call ends.
    pub fn fence(&self, token_id: &str) -> SessionFence {
        let mut state = self.state.borrow_mut();
        if !state.tokens.contains_key(token_id) {
            return SessionFence {
                signal: AbortSignal::aborted_with(session_token_invalid()),
                held: None,
            };
        }
        let controller = AbortController::new();
        let signal = controller.signal();
        let key = state.next_fence;
        state.next_fence += 1;
        state
            .fences
            .entry(token_id.to_owned())
            .or_default()
            .insert(key, controller);
        SessionFence {
            signal,
            held: Some((self.state.clone(), token_id.to_owned(), key)),
        }
    }

    /// Extend a live token's life by one TTL from now. Returns the new claims, or `None` when it is
    /// gone or still provisional.
    pub fn renew(&self, token_id: &str) -> Option<SessionTokenClaims> {
        // A provisional token lives one TTL at most: renewal starts once it is bound.
        if self.peek(token_id, |held| held.claims.provisional) != Some(false) || !self.still_valid(token_id) {
            return None;
        }
        let expires_at = self.clock.now() + self.ttl_ms;
        self.change(token_id, |held| {
            held.expires_at = expires_at;
            held.claims.expires_at = iso_from_ms(expires_at);
        })
    }

    /// Revoke a subject's tokens: all of them, or only those of a generation below `below` (the
    /// subject moved on; a provisional token has no generation yet and is kept: `bind` names it).
    /// Returns how many it revoked.
    pub fn revoke_subject(&self, input: SubjectRevocation<'_>) -> usize {
        let ended = self.ids(|claims| {
            let subject = &claims.subject;
            subject.kind == input.kind
                && subject.id == input.id
                && input
                    .below
                    .is_none_or(|below| !claims.provisional && subject.generation < below)
        });
        for token_id in &ended {
            self.drop_token(token_id, input.reason);
        }
        ended.len()
    }

    pub fn revoke(&self, token_id: &str, reason: SessionTokenRevocation) -> bool {
        self.drop_token(token_id, reason)
    }

    /// Every token, at the daemon's stop.
    pub fn revoke_all(&self, reason: SessionTokenRevocation) {
        for token_id in self.ids(|_| true) {
            self.drop_token(&token_id, reason);
        }
    }

    /// How many tokens are live, for tests and diagnostics.
    pub fn size(&self) -> usize {
        self.purge();
        self.state.borrow().tokens.len()
    }

    fn peek<T>(&self, token_id: &str, look: impl FnOnce(&Held) -> T) -> Option<T> {
        self.state.borrow().tokens.get(token_id).map(look)
    }

    fn change(&self, token_id: &str, change: impl FnOnce(&mut Held)) -> Option<SessionTokenClaims> {
        let mut state = self.state.borrow_mut();
        let held = state.tokens.get_mut(token_id)?;
        change(held);
        Some(held.claims.clone())
    }

    fn ids(&self, wanted: impl Fn(&SessionTokenClaims) -> bool) -> Vec<String> {
        let state = self.state.borrow();
        let wanted = state.tokens.iter().filter(|(_, held)| wanted(&held.claims));
        wanted.map(|(id, _)| id.clone()).collect()
    }

    /// Whether the token is there and has not expired. One that has is dropped.
    fn still_valid(&self, token_id: &str) -> bool {
        let Some(expires_at) = self.peek(token_id, |held| held.expires_at) else {
            return false;
        };
        let expired = expires_at <= self.clock.now();
        if expired {
            self.drop_token(token_id, SessionTokenRevocation::Expired);
        }
        !expired
    }

    fn purge(&self) {
        for token_id in self.ids(|_| true) {
            self.still_valid(&token_id);
        }
    }

    fn drop_token(&self, token_id: &str, reason: SessionTokenRevocation) -> bool {
        let mut state = self.state.borrow_mut();
        let Some(held) = state.tokens.shift_remove(token_id) else {
            return false;
        };
        state.served.remove(token_id);
        let waiters = state.served_waiters.remove(token_id).unwrap_or_default();
        let calls = state.fences.remove(token_id).unwrap_or_default();
        // What hears of it may call this store again.
        drop(state);
        for waiter in waiters {
            let _ = waiter.send(false);
        }
        for controller in calls.values() {
            controller.abort(session_token_invalid());
        }
        if let Some(on_revoke) = &self.hooks.on_revoke {
            on_revoke(&held.claims, reason);
        }
        true
    }
}

/// The audit hooks for a store (`session.token` records): each token's issue, its binding to a
/// generation and its end, with the reason. Identifiers only: the token id, toolset, subject kind,
/// id and generation. Never the secret, which the store never hands to these hooks.
pub fn session_token_audit(audit: Rc<dyn AuditSink>) -> SessionTokenHooks {
    let record = Rc::new(
        move |claims: &SessionTokenClaims, operation: &str, reason: Option<&str>| {
            let mut target = AuditTarget::new();
            let mut put = |key: &str, value: &str| target.insert(key.to_owned(), value.to_owned());
            put("tokenId", &claims.token_id);
            put("toolset", claims.toolset.as_str());
            put("subjectKind", &claims.subject.kind);
            put("subject", &claims.subject.id);
            put("generation", &claims.subject.generation.to_string());
            if claims.provisional {
                put("provisional", "true");
            }
            audit.record(AuditRecord {
                operation: Some(operation.to_owned()),
                target: Some(target),
                reason: reason.map(str::to_owned),
                ..AuditRecord::new(
                    orrery_js::date::now_iso(),
                    AuditEvent::SessionToken,
                    AuditTransport::Engine,
                    AuditOutcome::Succeeded,
                )
            });
        },
    );
    let (issued, bound) = (record.clone(), record.clone());
    SessionTokenHooks {
        on_issue: Some(Rc::new(move |claims| issued(claims, "session.token.issue", None))),
        on_bind: Some(Rc::new(move |claims| bound(claims, "session.token.bind", None))),
        on_revoke: Some(Rc::new(move |claims, reason| {
            record(claims, "session.token.revoke", Some(reason.as_str()));
        })),
    }
}

/// One toolset's server side: its tools for a subject, and one call.
#[async_trait(?Send)]
pub trait SessionToolset {
    async fn list(&self, claims: &SessionTokenClaims, signal: &AbortSignal) -> Result<Vec<SessionToolDefinition>>;

    /// One call. `signal` aborts when the token is revoked or the request ends. `live` says whether
    /// the token is still live for `claims` now (expiry included): a toolset that writes checks it at
    /// the write itself, under its store's lock, and refuses the write when it is false.
    async fn call(
        &self,
        claims: &SessionTokenClaims,
        params: SessionToolCallParams,
        signal: &AbortSignal,
        live: Rc<dyn Fn() -> bool>,
    ) -> Result<SessionToolCallResult>;
}

pub type SessionToolsets = IndexMap<SessionToolsetName, Rc<dyn SessionToolset>>;
