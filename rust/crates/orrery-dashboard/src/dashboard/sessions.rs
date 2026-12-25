//! Browser sessions for the daemon dashboard (#2006, docs/adr/0015-daemon-dashboard.md).
//!
//! A session is what a browser holds instead of a bearer credential. It is made once, from a
//! credential the person posts to `POST /dashboard/api/session`, and from then on the browser
//! presents only an opaque cookie. The session is that credential's principal and nothing more:
//! every request re-reads the credential (`CredentialStore::current`), so a revocation, an expiry
//! or a narrowed grant takes effect on the next request, exactly as on an open socket.
//!
//! - **The id is 256 random bits** and the daemon keeps only its SHA-256. A heap dump or a log
//!   line holding the table cannot be replayed as a cookie.
//! - **Memory only.** Nothing is written to disk, so a daemon restart ends every session.
//! - **Bound to the credential id and the listener** it was made on: a cookie set on the loopback
//!   listener is not a session on the tailnet ingress, and the reverse.
//! - **Lifetime:** idle `idle_ms`, absolute `absolute_ms`, never past the credential's own expiry.
//! - **A new id at every sign-in.** `open` never reuses or extends an id, so a cookie planted
//!   before sign-in (session fixation) is never the one that becomes signed in.
//! - **At most `max_sessions`.** A sign-in beyond that ends the session used least recently.
//! - **A public id beside the secret** (#2017): `ds_` and 96 random bits, drawn apart from the
//!   cookie value, so the owner can list and revoke a session (`dashboard.sessions.*`) by a name
//!   that says nothing about the cookie and cannot be turned into one.

use std::cell::{Cell, RefCell};
use std::cmp::Reverse;
use std::collections::HashMap;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::Clock;
use orrery_js::{buffer, date, string};
use orrery_sys::crypto;

use super::options::{DashboardListener, DashboardSessionLimits};

/// `/^[A-Za-z0-9_-]{43}$/`: a cookie value the daemon issued: 32 random bytes, base64url, no
/// padding.
pub(super) fn is_cookie_value(value: &str) -> bool {
    value.len() == 43
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

/// A new cookie value: 256 random bits.
pub(super) fn draw_cookie_value() -> String {
    buffer::to_base64url(&crypto::random_bytes::<32>())
}

/// One live session, as the daemon holds it. The cookie value itself is never kept.
#[derive(Debug)]
pub struct DashboardSession {
    /// The public id (#2017): what the owner lists and revokes, and what the audit log names.
    pub id: String,
    /// The principal the credential named at sign-in, for the audit log.
    pub principal: String,
    /// The credential the session was made from. Every request re-checks it.
    pub credential_id: String,
    pub listener: DashboardListener,
    /// The client address the listener saw at sign-in, when it had one.
    pub remote: Option<String>,
    pub created_at: i64,
    pub last_used_at: Cell<i64>,
    /// The absolute end: `created_at + absolute_ms`, or the credential's expiry if sooner.
    pub expires_at: i64,
}

/// Why a cookie is not a session. Audit only: the caller always gets the same answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionMiss {
    Unknown,
    Malformed,
    Idle,
    Expired,
    Listener,
}

impl SessionMiss {
    pub fn as_str(self) -> &'static str {
        match self {
            SessionMiss::Unknown => "unknown",
            SessionMiss::Malformed => "malformed",
            SessionMiss::Idle => "idle",
            SessionMiss::Expired => "expired",
            SessionMiss::Listener => "listener",
        }
    }
}

/// Why the table ended a session on its own, for the `session.closed` audit record. The ends a
/// caller asks for (`signed-out`, `replaced`, `revoked`, `credential-…`) are the caller's to name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionEnd {
    Evicted,
    Idle,
    Expired,
}

impl SessionEnd {
    pub fn as_str(self) -> &'static str {
        match self {
            SessionEnd::Evicted => "evicted",
            SessionEnd::Idle => "idle",
            SessionEnd::Expired => "expired",
        }
    }
}

/// Why there is no session, and the one that just ended, if that is why.
#[derive(Clone, Debug)]
pub struct NoSession {
    pub reason: SessionMiss,
    pub session: Option<Rc<DashboardSession>>,
}

impl NoSession {
    fn because(reason: SessionMiss) -> Self {
        NoSession { reason, session: None }
    }
}

/// Whose credential a session is made from.
#[derive(Clone, Copy, Debug)]
pub struct SessionPrincipal<'a> {
    pub id: &'a str,
    pub credential_id: &'a str,
    /// The credential's expiry, as an ISO time.
    pub expires_at: Option<&'a str>,
}

/// A new public id: 12 random bytes of its own, never derived from the cookie.
fn public_id() -> String {
    format!("ds_{}", buffer::to_base64url(&crypto::random_bytes::<12>()))
}

type OnEnd = Rc<dyn Fn(&Rc<DashboardSession>, SessionEnd)>;

pub struct DashboardSessions {
    /// Keyed by the SHA-256 of the cookie value.
    table: RefCell<IndexMap<String, Rc<DashboardSession>>>,
    limits: DashboardSessionLimits,
    clock: Rc<dyn Clock>,
    /// Told about every session the table ends on its own (eviction, idle, expiry).
    on_end: OnEnd,
}

impl DashboardSessions {
    pub fn new(limits: DashboardSessionLimits, clock: Rc<dyn Clock>, on_end: OnEnd) -> Self {
        DashboardSessions {
            table: RefCell::default(),
            limits,
            clock,
            on_end,
        }
    }

    /// How many sessions are live.
    pub fn size(&self) -> usize {
        self.table.borrow().len()
    }

    /// Make a session for the credential `principal` came from, on `listener`, and return the
    /// cookie value, which is never stored. The credential's expiry (ISO time) caps its lifetime.
    pub fn open(
        &self,
        principal: SessionPrincipal<'_>,
        listener: DashboardListener,
        remote: Option<&str>,
    ) -> (String, Rc<DashboardSession>) {
        let now = self.clock.now();
        self.sweep(now);
        while self.size() as i64 >= self.limits.max_sessions {
            self.evict_least_recent();
        }
        let absolute_end = now + self.limits.absolute_ms;
        let expires_at = match principal.expires_at.map(date::parse) {
            None => absolute_end,
            Some(Some(credential_end)) => absolute_end.min(credential_end),
            // An expiry that names no time ends the session at once.
            Some(None) => absolute_end.min(now),
        };
        let mut table = self.table.borrow_mut();
        let id = loop {
            let id = public_id();
            if table.values().all(|held| held.id != id) {
                break id;
            }
        };
        let session = Rc::new(DashboardSession {
            id,
            principal: principal.id.to_owned(),
            credential_id: principal.credential_id.to_owned(),
            listener,
            remote: remote
                .filter(|remote| !remote.is_empty())
                .map(|remote| string::slice(remote, 0, Some(200))),
            created_at: now,
            last_used_at: Cell::new(now),
            expires_at,
        });
        loop {
            let value = draw_cookie_value();
            let key = crypto::sha256_hex(&value);
            if table.contains_key(&key) {
                continue;
            }
            table.insert(key, session.clone());
            return (value, session);
        }
    }

    /// The session `value` names on `listener`, touched as used; or why there is none. A session
    /// found idle or past its end is removed here.
    pub fn resolve(&self, value: &str, listener: DashboardListener) -> Result<Rc<DashboardSession>, NoSession> {
        if !is_cookie_value(value) {
            return Err(NoSession::because(SessionMiss::Malformed));
        }
        let key = crypto::sha256_hex(value);
        let Some(session) = self.table.borrow().get(&key).cloned() else {
            return Err(NoSession::because(SessionMiss::Unknown));
        };
        if session.listener != listener {
            return Err(NoSession::because(SessionMiss::Listener));
        }
        let now = self.clock.now();
        if let Some(lapsed) = self.lapsed(&session, now) {
            self.table.borrow_mut().shift_remove(&key);
            (self.on_end)(&session, lapsed);
            return Err(NoSession {
                reason: match lapsed {
                    SessionEnd::Idle => SessionMiss::Idle,
                    SessionEnd::Expired | SessionEnd::Evicted => SessionMiss::Expired,
                },
                session: Some(session),
            });
        }
        session.last_used_at.set(now);
        Ok(session)
    }

    /// End the session `value` names, if there is one. Answers the session it ended.
    pub fn close(&self, value: Option<&str>) -> Option<Rc<DashboardSession>> {
        let value = value.filter(|value| is_cookie_value(value))?;
        self.table.borrow_mut().shift_remove(&crypto::sha256_hex(value))
    }

    /// Whether `session` is still a session, without counting as a use of it: what an open event
    /// stream asks while it idles (#2007), so a tab left open does not keep its session from going
    /// idle. A session found idle or past its end is removed here, as `resolve` removes it.
    pub fn alive(&self, session: &Rc<DashboardSession>) -> bool {
        let at = self.table.borrow().values().position(|held| Rc::ptr_eq(held, session));
        let Some(at) = at else { return false };
        let Some(lapsed) = self.lapsed(session, self.clock.now()) else {
            return true;
        };
        self.table.borrow_mut().shift_remove_index(at);
        (self.on_end)(session, lapsed);
        false
    }

    /// The live sessions, the most recently used first (#2017). Sessions found idle or past their
    /// end are removed first, as on a request. Listing touches none of them.
    pub fn list(&self) -> Vec<Rc<DashboardSession>> {
        self.sweep(self.clock.now());
        let mut sessions: Vec<_> = self.table.borrow().values().cloned().collect();
        sessions.sort_by_key(|session| Reverse((session.last_used_at.get(), session.created_at)));
        sessions
    }

    /// End the live session whose public id is `id` (#2017), and answer it; `None` when no live
    /// session has that id. The caller audits and closes its streams: the table does not call
    /// `on_end` for an end it was asked for, as it does not for `close`.
    pub fn revoke(&self, id: &str) -> Option<Rc<DashboardSession>> {
        self.sweep(self.clock.now());
        let mut table = self.table.borrow_mut();
        let at = table.values().position(|session| session.id == id)?;
        table.shift_remove_index(at).map(|(_, session)| session)
    }

    /// The time a session stops being usable if it is not used again.
    pub fn idle_end(&self, session: &DashboardSession) -> i64 {
        (session.last_used_at.get() + self.limits.idle_ms).min(session.expires_at)
    }

    fn lapsed(&self, session: &DashboardSession, now: i64) -> Option<SessionEnd> {
        if now >= session.expires_at {
            Some(SessionEnd::Expired)
        } else if now >= session.last_used_at.get() + self.limits.idle_ms {
            Some(SessionEnd::Idle)
        } else {
            None
        }
    }

    fn sweep(&self, now: i64) {
        let mut ended = Vec::new();
        self.table.borrow_mut().retain(|_, session| {
            let lapsed = self.lapsed(session, now);
            if let Some(lapsed) = lapsed {
                ended.push((session.clone(), lapsed));
            }
            lapsed.is_none()
        });
        for (session, why) in ended {
            (self.on_end)(&session, why);
        }
    }

    fn evict_least_recent(&self) {
        let evicted = {
            let mut table = self.table.borrow_mut();
            // The first of those used longest ago.
            let oldest = table
                .values()
                .enumerate()
                .min_by_key(|(_, session)| session.last_used_at.get())
                .map(|(at, _)| at);
            oldest.and_then(|at| table.shift_remove_index(at))
        };
        if let Some((_, session)) = evicted {
            (self.on_end)(&session, SessionEnd::Evicted);
        }
    }
}

/// How many failed sign-ins the limiter allows in its window, per address and per daemon.
#[derive(Clone, Copy, Debug)]
pub struct SignInLimits {
    pub per_address: usize,
    pub per_daemon: usize,
    pub window_ms: i64,
}

/// 5 failures a minute per client address, 30 a minute per daemon.
pub const SIGN_IN_LIMITS: SignInLimits = SignInLimits {
    per_address: 5,
    per_daemon: 30,
    window_ms: 60_000,
};

/// Addresses the limiter remembers at most; beyond it the stalest is forgotten.
const MAX_TRACKED_ADDRESSES: usize = 4096;

#[derive(Default)]
struct Failures {
    by_address: IndexMap<String, Vec<i64>>,
    daemon: Vec<i64>,
    /// Attempts reserved and not yet settled.
    pending_by_address: HashMap<String, usize>,
    pending_daemon: usize,
}

/// One sign-in attempt holding a slot in the limiter, taken by `SignInLimiter::reserve` before the
/// request body is awaited. Settle it exactly once: `failed` counts it as a failed sign-in,
/// `succeeded` gives the slot back. Later calls do nothing.
pub struct SignInAttempt {
    limiter: Rc<SignInLimiter>,
    address: String,
    settled: Cell<bool>,
}

impl SignInAttempt {
    pub fn failed(&self) {
        if self.release() {
            self.limiter.failed(&self.address);
        }
    }

    pub fn succeeded(&self) {
        self.release();
    }

    fn release(&self) -> bool {
        if self.settled.replace(true) {
            return false;
        }
        let mut state = self.limiter.state.borrow_mut();
        state.pending_daemon = state.pending_daemon.saturating_sub(1);
        if let Some(pending) = state.pending_by_address.get_mut(&self.address) {
            *pending -= 1;
            if *pending == 0 {
                state.pending_by_address.remove(&self.address);
            }
        }
        true
    }
}

/// Failed sign-ins in a sliding window. A sign-in is refused before its credential is read once
/// its address, or the daemon as a whole, has used up the window's failures.
///
/// Attempts still in flight count against the same limits (`reserve`): a slot is taken
/// synchronously, before the body is read, and held until the attempt settles. So requests that
/// arrive together cannot all pass the check and then all fail: at most `per_address` attempts
/// from one address, and `per_daemon` in all, are ever past the check without a recorded outcome.
pub struct SignInLimiter {
    limits: SignInLimits,
    clock: Rc<dyn Clock>,
    state: RefCell<Failures>,
}

impl SignInLimiter {
    pub fn new(limits: SignInLimits, clock: Rc<dyn Clock>) -> Rc<Self> {
        Rc::new(SignInLimiter {
            limits,
            clock,
            state: RefCell::default(),
        })
    }

    /// `None` to go ahead; otherwise the whole seconds until a sign-in may be tried. Counts
    /// recorded failures and attempts still in flight.
    pub fn retry_after(&self, address: &str) -> Option<i64> {
        let SignInLimits {
            per_address,
            per_daemon,
            window_ms,
        } = self.limits;
        let now = self.clock.now();
        let from = now - window_ms;
        let mut state = self.state.borrow_mut();
        state.daemon.retain(|at| *at > from);
        let emptied = state.by_address.get_mut(address).is_some_and(|mine| {
            mine.retain(|at| *at > from);
            mine.is_empty()
        });
        if emptied {
            state.by_address.shift_remove(address);
        }
        let mine = state.by_address.get(address).map_or(&[][..], Vec::as_slice);
        // The failure whose leaving the window makes room again.
        let blocking = |failures: &[i64], limit: usize| failures.get(failures.len().checked_sub(limit)?).copied();
        let waits = [blocking(mine, per_address), blocking(&state.daemon, per_daemon)];
        if let Some(latest) = waits.into_iter().flatten().max() {
            let until = latest + window_ms;
            return Some(((until - now) as f64 / 1000.0).ceil().max(1.0) as i64);
        }
        // Full only because of attempts still in flight: one of them settles soon.
        let pending = state.pending_by_address.get(address).copied().unwrap_or(0);
        if mine.len() + pending >= per_address || state.daemon.len() + state.pending_daemon >= per_daemon {
            return Some(1);
        }
        None
    }

    /// Check the limits and, if there is room, take a slot for one attempt from `address`, in one
    /// synchronous step. Answers the slot, or the whole seconds to wait.
    pub fn reserve(self: &Rc<Self>, address: &str) -> Result<SignInAttempt, i64> {
        if let Some(wait) = self.retry_after(address) {
            return Err(wait);
        }
        let mut state = self.state.borrow_mut();
        state.pending_daemon += 1;
        *state.pending_by_address.entry(address.to_owned()).or_default() += 1;
        Ok(SignInAttempt {
            limiter: self.clone(),
            address: address.to_owned(),
            settled: Cell::new(false),
        })
    }

    /// Count a failed sign-in from `address`.
    pub fn failed(&self, address: &str) {
        let now = self.clock.now();
        let mut state = self.state.borrow_mut();
        state.daemon.push(now);
        let mut mine = state.by_address.shift_remove(address).unwrap_or_default();
        mine.push(now);
        state.by_address.insert(address.to_owned(), mine);
        // The map keeps insertion order and an address is re-inserted on each failure, so the
        // first key is the one that failed longest ago.
        let excess = state.by_address.len().saturating_sub(MAX_TRACKED_ADDRESSES);
        state.by_address.drain(..excess);
    }
}
