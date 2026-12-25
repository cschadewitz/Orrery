//! The account the live app-server runs on, and its usage limits.

use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{ErrorCode, OrreryError, Promise};
use serde_json::{Value, json};

use crate::codex_app_server::codex_account_read_params;
use crate::codex_app_server_account::{
    CodexAccountContinuity, CodexAccountIdentity, CodexAccountKind, CodexRateLimits, codex_account_continuity,
    codex_account_identity, codex_account_switched, codex_limit_bucket, codex_rate_limits_problem, codex_signed_out,
    merge_codex_rate_limits,
};
use crate::json::text;
use crate::start::start;

use super::state::{Connection, LimitBucket, LimitReport, Session, failure_code};

/// When a usage-limit read began: the sequence number of the last update then, and the account's.
#[derive(Clone, Copy)]
pub(super) struct LimitRead {
    since: u64,
    generation: u64,
}

fn bucket_of(snapshot: &Value) -> &str {
    codex_limit_bucket(text(snapshot, "limitId"))
}

impl Session {
    /// A new account or process: what was known of its usage limits no longer holds.
    pub fn forget_limits(&self) {
        self.account_gen.set(self.account_gen.get() + 1);
        let published = !self.limit_buckets.borrow().is_empty();
        self.limit_buckets.borrow_mut().clear();
        self.limit_reports.borrow_mut().clear();
        if published && let Some(told) = &self.opts().on_rate_limits {
            told(None);
        }
    }

    /// A usage-limit snapshot from `c` into its bucket. A read (`read`) is dropped when the account
    /// or process changed since it began, or Codex updated the bucket since; it is never evidence
    /// about a turn, since finishing during one says nothing of when Codex measured it.
    pub fn apply_limits(&self, c: &Rc<Connection>, snapshot: &Value, read: Option<LimitRead>) {
        if !self.is_live(c) || read.is_some_and(|read| read.generation != self.account_gen.get()) {
            return;
        }
        // While the account is being read again, or is refused, no one's usage is reported.
        if self.pending_account_check().is_some() || self.account_problem.borrow().is_some() {
            return;
        }
        let bucket = bucket_of(snapshot);
        let limits = {
            let buckets = self.limit_buckets.borrow();
            let previous = buckets.get(bucket);
            if let (Some(read), Some(previous)) = (read, previous)
                && previous.seq > read.since
            {
                return;
            }
            merge_codex_rate_limits(previous.map(|bucket| &bucket.limits), snapshot)
        };
        let seq = self.limit_seq.get() + 1;
        self.limit_seq.set(seq);
        let known = LimitBucket {
            limits: limits.clone(),
            seq,
        };
        self.limit_buckets.borrow_mut().insert(bucket.to_owned(), known);
        if read.is_none() {
            self.limit_reports.borrow_mut().push(LimitReport {
                seq,
                snapshot: snapshot.clone(),
            });
        }
        if let Some(told) = &self.opts().on_rate_limits {
            told(Some(&limits));
        }
    }

    /// What Codex reported after sequence number `since`, per bucket, merging only those reports:
    /// nothing known from before counts. Older reports are dropped, since only one turn runs at a
    /// time.
    pub fn limits_since(&self, since: u64) -> Vec<CodexRateLimits> {
        let mut reports = self.limit_reports.borrow_mut();
        reports.retain(|report| report.seq > since);
        let mut by_bucket: IndexMap<&str, CodexRateLimits> = IndexMap::new();
        for LimitReport { snapshot, .. } in reports.iter() {
            let bucket = bucket_of(snapshot);
            let merged = merge_codex_rate_limits(by_bucket.get(bucket), snapshot);
            by_bucket.insert(bucket, merged);
        }
        by_bucket.into_values().collect()
    }

    /// Read `c`'s account again after Codex reported it changed, as `c.account`. `None` when the
    /// read failed: no answer in time, a refusal, or the connection lost.
    pub async fn reread_account(&self, c: &Connection) -> Option<CodexAccountIdentity> {
        c.account_updated.set(false);
        let answer = c.request("account/read", codex_account_read_params()).await.ok()?;
        let Some(now) = codex_account_identity(&answer) else {
            c.close_on_protocol_error("an account/read answer with a shape Orrery does not know");
            return None;
        };
        *c.account.borrow_mut() = Some(now.clone());
        Some(now)
    }

    /// Whether `now` may run turns for a session that started on `then`; its refusal otherwise.
    pub fn account_refusal(&self, now: &CodexAccountIdentity, then: &CodexAccountIdentity) -> Option<OrreryError> {
        if now.signed_out {
            return Some(codex_signed_out(self.agent_id()));
        }
        match codex_account_continuity(now, then) {
            CodexAccountContinuity::Different => return Some(codex_account_switched(self.agent_id())),
            CodexAccountContinuity::Unverifiable => self.logger().info(
                "Codex reports no account id for this kind of login, so Orrery cannot confirm it is the same account",
                json!({ "kind": now.status.kind.as_str() }),
            ),
            CodexAccountContinuity::Same => {}
        }
        None
    }

    /// The account re-read in progress, read anew each time (it changes across awaits).
    pub fn pending_account_check(&self) -> Option<Promise<()>> {
        self.account_check.borrow().clone()
    }

    /// After Codex reports the account changed on the live connection: new turns wait for the
    /// re-read, and are refused while the user is signed out, on another account, or the account
    /// could not be confirmed. Only the latest re-read counts; usage limits start over.
    pub fn recheck_account(self: &Rc<Self>, c: &Rc<Connection>) {
        let read = self.account_reads.get() + 1;
        self.account_reads.set(read);
        // What was reported of the usage limits, and any read begun before this, may describe an
        // account that is gone.
        self.forget_limits();
        let generation = self.account_gen.get();
        let (check, done) = Promise::with_resolver();
        *self.account_check.borrow_mut() = Some(check);
        let (session, c) = (self.clone(), c.clone());
        // It answers to nobody: what it found is on the session.
        drop(start(async move {
            session.confirm_account(&c, read).await;
            if session.account_reads.get() == read {
                *session.account_check.borrow_mut() = None;
            }
            done.resolve(());
            // Allowed again: its usage limits are read anew, bound to this check. Right after it, so
            // no other update can come in between; and refused by `read_rate_limits` once anything
            // moved.
            session.read_rate_limits(&c, generation).await;
        }));
    }

    async fn confirm_account(&self, c: &Connection, read: u64) {
        let then = self.session_account.borrow().clone();
        let now = self.reread_account(c).await;
        let Some(then) = then.filter(|_| read == self.account_reads.get()) else {
            return;
        };
        let Some(now) = now else {
            // A lost connection is the restart's to deal with: it reads the account again.
            *self.account_problem.borrow_mut() = c.closed().is_none().then(|| {
                self.refusal(
                    ErrorCode::NotSupported,
                    "Codex reported its account changed, and Orrery could not read it again. Orrery starts no new \
                     turn until it can; start a new session.",
                    json!({ "reason": "codex-account-unconfirmed" }),
                )
            });
            return;
        };
        let problem = self.account_refusal(&now, &then);
        let refused = problem.as_ref().and_then(|problem| problem.detail("reason")).cloned();
        *self.account_problem.borrow_mut() = problem;
        self.logger().info(
            "Codex reported its account changed",
            json!({
                "kind": now.status.kind.as_str(),
                "planType": now.status.plan_type,
                "refused": refused,
            }),
        );
        if let Some(told) = &self.opts().on_account {
            told(&now.status);
        }
    }

    /// Codex's usage limits, read once a ChatGPT login is in place (Codex answers no other login): in
    /// the background, since the read goes to OpenAI, and only as diagnostics. Every bucket Codex
    /// answers with is kept apart, and none overwrites an update Codex sent after the read began.
    pub async fn read_rate_limits(&self, c: &Rc<Connection>, generation: u64) {
        // Only for the live connection's confirmed, allowed account, as of `generation`.
        let current = || {
            self.is_live(c)
                && generation == self.account_gen.get()
                && self.pending_account_check().is_none()
                && self.account_problem.borrow().is_none()
        };
        let chatgpt = c
            .account
            .borrow()
            .as_ref()
            .is_some_and(|account| account.status.kind == CodexAccountKind::Chatgpt);
        if !current() || !chatgpt {
            return;
        }
        let read = LimitRead {
            since: self.limit_seq.get(),
            generation,
        };
        let params = json!({ "excludeResetCreditDetails": true });
        let answer = match c.request_within("account/rateLimits/read", params, 10_000).await {
            Ok(answer) => answer,
            Err(error) => {
                self.logger().debug(
                    "Codex reported no usage limits",
                    json!({ "code": failure_code(&error) }),
                );
                return;
            }
        };
        // Begun before the account was read again or another app-server took over: dropped unread.
        if !current() {
            return;
        }
        let snapshots: Vec<&Value> = match answer.get("rateLimitsByLimitId") {
            None | Some(Value::Null) => vec![answer.get("rateLimits").unwrap_or(&Value::Null)],
            Some(Value::Object(by_id)) => by_id.values().collect(),
            Some(_) => vec![&Value::Null],
        };
        if let Some(problem) = snapshots
            .iter()
            .find_map(|snapshot| codex_rate_limits_problem(snapshot))
        {
            c.close_on_protocol_error(&format!("an account/rateLimits/read answer with {problem}"));
            return;
        }
        for snapshot in snapshots {
            self.apply_limits(c, snapshot, Some(read));
        }
    }

    /// `read_rate_limits` in the background, for the account as it is now.
    pub fn read_rate_limits_soon(self: &Rc<Self>, c: &Rc<Connection>) {
        let (session, c, generation) = (self.clone(), c.clone(), self.account_gen.get());
        drop(start(async move { session.read_rate_limits(&c, generation).await }));
    }
}
