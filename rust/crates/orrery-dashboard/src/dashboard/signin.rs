//! Approve-in-app sign-in (#2018, protocol 2.99): the daemon's table of browsers waiting for the
//! owner to approve them.
//!
//! A browser asks (`POST /dashboard/api/signin`) and gets two things: a short code it shows, and
//! a pre-session cookie it cannot read. The code is what the owner types; the cookie is what
//! claims the approval. So a code read off a screen over someone's shoulder signs nobody in: the
//! browser that asked holds the only cookie that turns the approval into a session.
//!
//! - **The cookie value is 256 random bits**, and the table keeps only its SHA-256, as the
//!   session table does (`sessions.rs`).
//! - **The code is 8 characters** from `DASHBOARD_SIGNIN_CODE_ALPHABET` (31 characters), drawn
//!   apart from the cookie. `answer` compares a typed code with every waiting request in
//!   constant time, and never stops at the first match.
//! - **Short-lived and bounded.** A request lives `ttl_ms`; at most `max_waiting` wait at once; a
//!   code that matches none counts as a wrong answer against every one waiting, and the
//!   `max_wrong_answers`th voids it. At most `max_wrong_answers × max_waiting` guesses are ever
//!   tried against codes that live 5 minutes.
//! - **Used once.** An approved request is claimed by the first `signin/wait` with its cookie and
//!   leaves the table. One that is never claimed has its credential revoked when it ends
//!   (`on_end`), so an approval nobody collected does not leave a credential behind.
//! - **Memory only**, like the sessions: a restart ends every request.
//! - **It says when the waiting list changed** (protocol 2.106): `on_change` listeners hear that a
//!   request was made, approved, denied, voided, replaced or ended, and nothing about which, so the
//!   `dashboard.signin.changed` push built on it carries no code. A request ends at a known time,
//!   so the table keeps one timer for the earliest end and sweeps then: an expiry is heard when it
//!   happens, not at the next call that happens to sweep.
//!
//! The table issues nothing and opens no session: the owner method (`owner.rs`) issues the
//! credential and the route (`routes.rs`) makes the session, so the session is made exactly as a
//! pasted credential's is.

use std::cell::{Cell, RefCell};
use std::cmp::Reverse;
use std::rc::{Rc, Weak};
use std::time::Duration;

use indexmap::IndexMap;
use orrery_base::{Clock, Listeners, Subscription};
use orrery_js::string;
use orrery_sys::crypto;
use subtle::ConstantTimeEq;
use tokio::task::AbortHandle;

use super::options::DashboardListener;
use super::sessions::{draw_cookie_value, is_cookie_value};
use crate::wire::dashboard::{
    DASHBOARD_SIGNIN_CODE_ALPHABET, DASHBOARD_SIGNIN_CODE_LENGTH, DASHBOARD_SIGNIN_MAX_WAITING,
    DASHBOARD_SIGNIN_MAX_WRONG_ANSWERS, DASHBOARD_SIGNIN_TTL_MS, normalize_sign_in_code,
};

#[derive(Clone, Copy, Debug)]
pub struct SignInRequestLimits {
    pub ttl_ms: i64,
    pub max_waiting: usize,
    pub max_wrong_answers: i64,
}

/// `DASHBOARD_SIGNIN_LIMITS`, the part the table keeps.
pub const SIGN_IN_REQUEST_LIMITS: SignInRequestLimits = SignInRequestLimits {
    ttl_ms: DASHBOARD_SIGNIN_TTL_MS,
    max_waiting: DASHBOARD_SIGNIN_MAX_WAITING as usize,
    max_wrong_answers: DASHBOARD_SIGNIN_MAX_WRONG_ANSWERS,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignInState {
    Waiting,
    /// While the owner's approval issues its credential.
    Approving,
    Approved,
}

/// One request, as the daemon holds it. Neither the cookie value nor a token is ever kept.
#[derive(Debug)]
pub struct SignInRequest {
    /// The code, normalized: 8 characters, no hyphen.
    pub code: String,
    pub listener: DashboardListener,
    pub remote: Option<String>,
    pub created_at: i64,
    pub expires_at: i64,
    state: Cell<SignInState>,
    wrong: Cell<i64>,
    credential_id: RefCell<Option<String>>,
}

impl SignInRequest {
    pub fn state(&self) -> SignInState {
        self.state.get()
    }

    /// Wrong answers counted against it.
    pub fn wrong(&self) -> i64 {
        self.wrong.get()
    }

    /// The credential issued for it, once approved. Its token was never kept.
    pub fn credential_id(&self) -> Option<String> {
        self.credential_id.borrow().clone()
    }
}

/// Why a request left the table without being claimed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignInEnd {
    Expired,
    Denied,
    Voided,
    Replaced,
}

impl SignInEnd {
    pub fn as_str(self) -> &'static str {
        match self {
            SignInEnd::Expired => "expired",
            SignInEnd::Denied => "denied",
            SignInEnd::Voided => "voided",
            SignInEnd::Replaced => "replaced",
        }
    }
}

/// `max_waiting` requests are already held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SignInTableFull;

/// A request that was made, and its pre-session cookie value.
#[derive(Clone, Debug)]
pub struct StartedSignIn {
    pub value: String,
    pub request: Rc<SignInRequest>,
}

/// Why a pre-session cookie names no request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignInMiss {
    Malformed,
    Unknown,
    Listener,
    Expired,
}

impl SignInMiss {
    pub fn as_str(self) -> &'static str {
        match self {
            SignInMiss::Malformed => "malformed",
            SignInMiss::Unknown => "unknown",
            SignInMiss::Listener => "listener",
            SignInMiss::Expired => "expired",
        }
    }
}

/// `randomInt(31)`: a character of the alphabet, drawn uniformly. A byte past the last whole
/// multiple of its length is drawn again, so there is no modulo bias.
fn draw_character() -> char {
    let alphabet = DASHBOARD_SIGNIN_CODE_ALPHABET.as_bytes();
    let whole = 256 - 256 % alphabet.len();
    loop {
        let [byte] = crypto::random_bytes::<1>();
        if usize::from(byte) < whole {
            return char::from(alphabet[usize::from(byte) % alphabet.len()]);
        }
    }
}

/// A new code.
fn draw_code() -> String {
    (0..DASHBOARD_SIGNIN_CODE_LENGTH).map(|_| draw_character()).collect()
}

/// What a change listener hears: only when, by the table's clock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignInChange {
    pub at: String,
}

type OnEnd = Rc<dyn Fn(&Rc<SignInRequest>, SignInEnd)>;

pub struct DashboardSignIns {
    /// Keyed by the SHA-256 of the pre-session cookie value.
    table: RefCell<IndexMap<String, Rc<SignInRequest>>>,
    listeners: Listeners<SignInChange>,
    /// The one timer, set for the earliest end of a request held.
    timer: RefCell<Option<(i64, AbortHandle)>>,
    limits: SignInRequestLimits,
    clock: Rc<dyn Clock>,
    /// Told about every request that ends without being claimed, approved or not.
    on_end: OnEnd,
    me: Weak<DashboardSignIns>,
}

impl DashboardSignIns {
    pub fn new(limits: SignInRequestLimits, clock: Rc<dyn Clock>, on_end: OnEnd) -> Rc<Self> {
        Rc::new_cyclic(|me| DashboardSignIns {
            table: RefCell::default(),
            listeners: Listeners::new(),
            timer: RefCell::default(),
            limits,
            clock,
            on_end,
            me: me.clone(),
        })
    }

    /// Hear every change to the waiting list (2.106): a request made, approved, denied, voided,
    /// replaced or ended. The listener is told when, and nothing about the request.
    pub fn on_change(&self, listener: impl Fn(&SignInChange) + 'static) -> Subscription {
        self.listeners.subscribe(listener)
    }

    /// Stop the expiry timer: the daemon is closing. Requests already held stay until swept.
    pub fn close(&self) {
        self.stop_timer();
    }

    fn stop_timer(&self) {
        if let Some((_, timer)) = self.timer.take() {
            timer.abort();
        }
    }

    /// Tell every listener.
    fn changed(&self) {
        self.listeners.emit(&SignInChange {
            at: self.clock.iso_now(),
        });
    }

    /// Keep the timer on the earliest end of a request held, or none when nothing is held.
    fn schedule(&self) {
        let earliest = self.table.borrow().values().map(|request| request.expires_at).min();
        if self.timer.borrow().as_ref().map(|(at, _)| *at) == earliest {
            return;
        }
        self.stop_timer();
        let Some(earliest) = earliest else { return };
        let wait = u64::try_from(earliest - self.clock.now()).unwrap_or(0);
        let me = self.me.clone();
        let task = orrery_base::spawn(async move {
            tokio::time::sleep(Duration::from_millis(wait)).await;
            if let Some(table) = me.upgrade() {
                // Forgotten before the sweep, so what it schedules next does not stop this task.
                table.timer.take();
                table.sweep();
                table.schedule();
            }
        });
        *self.timer.borrow_mut() = Some((earliest, task.abort_handle()));
    }

    /// Requests held now, waiting, approving or approved.
    pub fn size(&self) -> usize {
        self.sweep();
        self.table.borrow().len()
    }

    /// Make a request on `listener` and return its pre-session cookie value, which is never stored.
    /// `previous` is the cookie the browser already holds: its request, if any, is replaced, so one
    /// browser holds one request. Full when `max_waiting` are already held.
    pub fn start(
        &self,
        listener: DashboardListener,
        remote: Option<&str>,
        previous: Option<&str>,
    ) -> Result<StartedSignIn, SignInTableFull> {
        self.sweep();
        let replaced = previous
            .filter(|value| is_cookie_value(value))
            .and_then(|value| self.table.borrow_mut().shift_remove(&crypto::sha256_hex(value)));
        if let Some(replaced) = &replaced {
            (self.on_end)(replaced, SignInEnd::Replaced);
        }
        if self.table.borrow().len() >= self.limits.max_waiting {
            if replaced.is_some() {
                self.moved();
            }
            return Err(SignInTableFull);
        }
        let started = {
            let mut table = self.table.borrow_mut();
            let code = loop {
                let code = draw_code();
                if table.values().all(|held| held.code != code) {
                    break code;
                }
            };
            let now = self.clock.now();
            let request = Rc::new(SignInRequest {
                code,
                listener,
                remote: remote
                    .filter(|remote| !remote.is_empty())
                    .map(|remote| string::slice(remote, 0, Some(200))),
                created_at: now,
                expires_at: now + self.limits.ttl_ms,
                state: Cell::new(SignInState::Waiting),
                wrong: Cell::new(0),
                credential_id: RefCell::default(),
            });
            loop {
                let value = draw_cookie_value();
                let key = crypto::sha256_hex(&value);
                if !table.contains_key(&key) {
                    table.insert(key, request.clone());
                    break StartedSignIn { value, request };
                }
            }
        };
        self.moved();
        Ok(started)
    }

    /// The request a pre-session cookie names on `listener`, or why there is none. Touches nothing.
    pub fn lookup(&self, value: Option<&str>, listener: DashboardListener) -> Result<Rc<SignInRequest>, SignInMiss> {
        let value = value
            .filter(|value| is_cookie_value(value))
            .ok_or(SignInMiss::Malformed)?;
        let key = crypto::sha256_hex(value);
        let request = self.table.borrow().get(&key).cloned().ok_or(SignInMiss::Unknown)?;
        if request.listener != listener {
            return Err(SignInMiss::Listener);
        }
        if self.clock.now() >= request.expires_at {
            self.table.borrow_mut().shift_remove(&key);
            (self.on_end)(&request, SignInEnd::Expired);
            self.moved();
            return Err(SignInMiss::Expired);
        }
        Ok(request)
    }

    /// Take the approved request `value` names out of the table, once: the caller makes the session.
    /// `None` when it is not (or no longer) an approved request on `listener`.
    pub fn claim(&self, value: &str, listener: DashboardListener) -> Option<Rc<SignInRequest>> {
        let found = self.lookup(Some(value), listener).ok()?;
        if found.state() != SignInState::Approved {
            return None;
        }
        self.table.borrow_mut().shift_remove(&crypto::sha256_hex(value));
        // An approved request was already off the waiting list: only the timer moves.
        self.schedule();
        Some(found)
    }

    /// The waiting requests, the newest first. Approving and approved ones are not waiting.
    pub fn waiting(&self) -> Vec<Rc<SignInRequest>> {
        self.sweep();
        let mut waiting = self.held(|request| request.state() == SignInState::Waiting);
        waiting.sort_by_key(|request| Reverse(request.created_at));
        waiting
    }

    fn held(&self, wanted: impl Fn(&SignInRequest) -> bool) -> Vec<Rc<SignInRequest>> {
        let table = self.table.borrow();
        table.values().filter(|request| wanted(request)).cloned().collect()
    }

    fn remove(&self, request: &Rc<SignInRequest>) {
        self.table.borrow_mut().retain(|_, held| !Rc::ptr_eq(held, request));
    }

    fn holds(&self, request: &Rc<SignInRequest>) -> bool {
        self.table.borrow().values().any(|held| Rc::ptr_eq(held, request))
    }

    /// The owner's answer to `typed`: the waiting request it names, now marked `Approving` (for an
    /// approval) or removed (for a denial); or `None`, which counts one wrong answer against every
    /// waiting request and voids any that reaches `max_wrong_answers`.
    ///
    /// Every waiting request's code is compared, in constant time, whatever matched first.
    pub fn answer(&self, typed: &str, approve: bool) -> Option<Rc<SignInRequest>> {
        self.sweep();
        let code = normalize_sign_in_code(typed);
        let given = code
            .clone()
            .unwrap_or_else(|| "\0".repeat(DASHBOARD_SIGNIN_CODE_LENGTH));
        let mut matched = None;
        for request in self.held(|_| true) {
            let same = bool::from(given.as_bytes().ct_eq(request.code.as_bytes()));
            if same && code.is_some() && request.state() == SignInState::Waiting && matched.is_none() {
                matched = Some(request);
            }
        }
        let Some(request) = matched else {
            let mut voided = false;
            for request in self.held(|request| request.state() == SignInState::Waiting) {
                request.wrong.set(request.wrong() + 1);
                if request.wrong() >= self.limits.max_wrong_answers {
                    self.remove(&request);
                    (self.on_end)(&request, SignInEnd::Voided);
                    voided = true;
                }
            }
            // A wrong answer that voids nothing changes nothing `pending` shows.
            if voided {
                self.moved();
            }
            return None;
        };
        if approve {
            request.state.set(SignInState::Approving);
            self.changed();
        } else {
            self.remove(&request);
            (self.on_end)(&request, SignInEnd::Denied);
            self.moved();
        }
        Some(request)
    }

    /// The approval of `request` issued `credential_id`. `false` when the request left the table
    /// meanwhile (it expired while the credential was issued): the caller revokes the credential.
    pub fn approved(&self, request: &Rc<SignInRequest>, credential_id: &str) -> bool {
        self.sweep();
        if !self.holds(request) || request.state() != SignInState::Approving {
            return false;
        }
        request.state.set(SignInState::Approved);
        *request.credential_id.borrow_mut() = Some(credential_id.to_owned());
        true
    }

    /// The approval of `request` failed to issue: it waits again, if it still lives.
    pub fn failed(&self, request: &Rc<SignInRequest>) {
        if request.state() != SignInState::Approving {
            return;
        }
        request.state.set(SignInState::Waiting);
        if self.holds(request) {
            self.changed();
        }
    }

    /// Remove every request that has ended.
    pub fn sweep(&self) {
        let now = self.clock.now();
        let ended = self.held(|request| now >= request.expires_at);
        for request in &ended {
            self.remove(request);
            (self.on_end)(request, SignInEnd::Expired);
        }
        if !ended.is_empty() {
            self.moved();
        }
    }

    /// The table lost or gained a request: move the timer and tell the listeners.
    fn moved(&self) {
        self.schedule();
        self.changed();
    }
}

impl Drop for DashboardSignIns {
    fn drop(&mut self) {
        self.stop_timer();
    }
}
