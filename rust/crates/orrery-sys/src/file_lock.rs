//! Cross-process mutex directories. Only the remover of an exact owner token may rmdir.
//!
//! A lock is a directory that holds one file, whose name and contents say who made it. The daemons in
//! TypeScript and in Rust, and the command line, take the same locks, so the names, the contents and every
//! rule about when a lock may be cleared are the same here.

use std::ops::ControlFlow;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use orrery_base::error_code::ErrorCode;
use orrery_base::{OrreryError, Result, json};
use orrery_js::json::{self as js_json, SyntaxError};
use orrery_js::{date, number};
use serde_json::{Map, Value};
use tokio::time::{Instant, MissedTickBehavior};

use crate::error::{NodeError, SysResult};
use crate::fs::{self, OpenFlags};
use crate::identity::{Place, boot_of};
use crate::{crypto, path, process};

mod claim;

use claim::{Contender, Hold};

pub use crate::identity::{liveness_domain, machine_tag};
pub use crate::process::alive as process_alive;

/// When a lock left by a holder that is gone may be cleared automatically.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Recovery {
    /// The holder named this host name and its pid is not running here, or it recorded an earlier kernel
    /// boot of this machine (#1197).
    #[default]
    Host,
    /// Only when the holder recorded the same liveness domain as this process (on Linux, this kernel boot
    /// and this pid namespace) and its pid is not running. A host name does not prove that pids are
    /// comparable (two containers, two machines on one share), so anything less is left for a person to
    /// clear, and writers time out with `STORE_LOCK_TIMEOUT` meanwhile. Every writer sharing a lock must use
    /// the same mode (#701 review: the config file's lock).
    Provable,
}

/// `FileLockOptions`. Its `staleMs` had no effect any more and is not here: a live or unknown owner is never
/// broken by age.
#[derive(Clone, Default)]
pub struct FileLockOptions {
    /// Give up, with `STORE_LOCK_TIMEOUT`, after this long. Default 60 s.
    pub timeout_ms: Option<i64>,
    pub on_broken: Option<Rc<dyn Fn(LockHolder)>>,
    pub recovery: Recovery,
}

/// The lock options every writer of `orrery.config.yaml` passes: provable owner recovery only.
pub const CONFIG_FILE_LOCK: FileLockOptions = FileLockOptions {
    timeout_ms: None,
    on_broken: None,
    recovery: Recovery::Provable,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LockHolder {
    pub pid: i64,
    pub at: f64,
}

/// How often a holder touches its own owner token while it holds the lock (#103). The touch moves the
/// token's modification time and nothing else; a contender only compares what it sees with what it saw
/// earlier, never with its own clock, so clock skew between hosts does not matter.
pub const LOCK_HEARTBEAT_MS: u64 = 1_000;
/// How long a contender must see a beating token stand still before it calls the holder silent.
pub const LOCK_SILENT_AFTER_MS: u64 = 5 * LOCK_HEARTBEAT_MS;

const DEFAULT_TIMEOUT_MS: i64 = 60_000;
const MAX_BACKOFF_MS: f64 = 32.0;

/// `/^owner\.\d+\.[a-f0-9-]+\.json$/`
fn is_token(name: &str) -> bool {
    let parts = name
        .strip_prefix("owner.")
        .and_then(|rest| rest.strip_suffix(".json"))
        .and_then(|rest| rest.split_once('.'));
    parts.is_some_and(|(pid, id)| {
        !pid.is_empty()
            && pid.bytes().all(|byte| byte.is_ascii_digit())
            && !id.is_empty()
            && id.bytes().all(|byte| matches!(byte, b'a'..=b'f' | b'0'..=b'9' | b'-'))
    })
}

/// The boot and the machine in a token's name, `owner.<pid>.<boot>-<machine>-<uuid>.json`: what the name
/// alone says about its holder.
fn named(token: &str) -> Option<(&str, &str)> {
    if !is_token(token) {
        return None;
    }
    let id = token.strip_suffix(".json")?.rsplit_once('.')?.1;
    let mut groups = id.split('-');
    let boot = groups.next()?;
    let machine = groups.next()?;
    let uuid: Vec<usize> = groups.map(str::len).collect();
    (boot.len() == 32 && machine.len() == 16 && uuid == [8, 4, 4, 4, 12]).then_some((boot, machine))
}

/// What a token's contents record, where they could be read.
struct Recorded<'a> {
    domain: Option<&'a Value>,
    machine: Option<&'a Value>,
}

fn boot_in(domain: Option<&Value>) -> Option<String> {
    boot_of(domain?.as_str()?)
}

/// Whether a holder was this machine in an earlier boot (#1197). Every process of an earlier boot is gone, so
/// such a holder is dead whatever its pid now names: after a power loss the pid is often reused, by an
/// unrelated process or by the restarted daemon itself.
///
/// Only positive identity counts. A wall clock proves nothing (corrected forward, it moves the computed boot
/// time past a live holder's timestamps), and a different boot id alone says only "not this boot", not "this
/// machine". So: a readable token, whose host the caller has already matched, by the boot id in its liveness
/// domain; a torn one, or a readable one with no Linux domain (Windows records none), only by its name, which
/// must carry both this machine's tag and another boot. Anything less (another or unknown machine, a
/// platform without boot identity, a token from before #1197) is no, and the lock fails closed.
fn from_earlier_boot(place: &Place, token: &str, recorded: Option<&Recorded<'_>>) -> bool {
    let Some(ours) = place.boot.as_deref() else {
        return false;
    };
    let named = named(token);
    let machine = place.machine.as_deref();
    let recorded_here = |value: &Value| machine.is_some_and(|machine| value.as_str() == Some(machine));
    if let Some(recorded) = recorded {
        if let Some(theirs) = boot_in(recorded.domain) {
            if theirs.replace('-', "") == ours {
                return false;
            }
            // A host name is not a machine (#103): two machines, or two clones of one, can share a name and
            // a store. Where the token says which machine wrote it, in its contents (since #103) or its name
            // (since #1197), that must be this one. Only a token older than both is judged by its host name
            // alone, as before.
            if let Some(recorded_machine) = recorded.machine {
                return recorded_here(recorded_machine);
            }
            if let Some((_, named_machine)) = named {
                return machine == Some(named_machine);
            }
            return true;
        }
        // No Linux boot in its contents (a torn token, or one from Windows, which records no liveness
        // domain): only its name, which must carry this machine's tag and another boot (#947). A machine
        // recorded in its contents must be this one too.
        if recorded.machine.is_some_and(|value| !recorded_here(value)) {
            return false;
        }
    }
    named.is_some_and(|(boot, named_machine)| machine == Some(named_machine) && boot != ours)
}

/// Where a holder that named this host recorded it ran, compared with this process (#103).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Domain {
    /// This pid namespace on this boot, or no domain recorded (a platform without one, or a token from
    /// before domains), so its pid may be probed as before.
    Same,
    /// This boot, another pid namespace: a container beside the host or two containers sharing a store and
    /// a host name.
    OtherNamespace,
    /// Another boot, a domain this process cannot read, or a recorded domain while this process has none.
    OtherMachine,
}

/// Only [`Domain::Same`] is ever probed: elsewhere a pid means nothing here, a live holder could look dead,
/// and the lock is left for a person.
fn domain_of(place: &Place, domain: Option<&Value>) -> Domain {
    let Some(recorded) = domain else { return Domain::Same };
    match place.domain.as_deref() {
        // `null === null`.
        None if recorded.is_null() => Domain::Same,
        None => Domain::OtherMachine,
        Some(ours) if recorded.as_str() == Some(ours) => Domain::Same,
        Some(ours) => match boot_in(domain) {
            Some(boot) if Some(&boot) == boot_of(ours).as_ref() => Domain::OtherNamespace,
            _ => Domain::OtherMachine,
        },
    }
}

/// Whether `token` is no longer in `dir`, for an error of a call on it. A new lock that is yet to be filled may
/// stand there by then, and on macOS nobody can look for a token in it ([`claim::marked`]): the call gives EACCES,
/// where other systems say ENOENT.
fn is_unlisted(dir: &str, token: &str) -> bool {
    match fs::sync::readdir(dir) {
        Ok(names) => !names.iter().any(|name| name == token),
        Err(error) => error.is("ENOENT"),
    }
}

fn remove_token(lock: &str, token: &str) -> SysResult<bool> {
    match fs::sync::unlink(path::join(&[lock, token])) {
        Err(error) if error.is("ENOENT") || is_unlisted(lock, token) => return Ok(false),
        result => result?,
    }
    // Crucially, only the successful unlink winner gets here. A delayed contender cannot remove a
    // successor's directory after its old token disappeared.
    fs::sync::rmdir(lock)?;
    Ok(true)
}

/// Windows refuses a call on a file whose deletion is not finished. It is a held lock, not an error.
fn sharing(windows: bool, error: &NodeError) -> bool {
    windows && ["EPERM", "EACCES"].contains(&error.code)
}

/// `stillHeld`: proves, just before a commit, that this holder still has its lock.
#[derive(Clone, Debug)]
pub struct HeldLock {
    lock: Rc<str>,
    token: Rc<str>,
}

impl HeldLock {
    /// Fails with `STORE_LOCK_LOST` unless this holder's own token is still in the lock directory.
    pub async fn still_held(&self) -> Result<()> {
        match fs::stat(&*self.token).await {
            Ok(_) => Ok(()),
            Err(error) if error.is("ENOENT") || error.is("ENOTDIR") => Err(OrreryError::new(
                ErrorCode::StoreLockLost,
                format!("lock {} is no longer held by this writer", self.lock),
            )
            .with_details(json!({ "path": &*self.lock }))),
            Err(error) => Err(error.into()),
        }
    }
}

/// Runs `work` holding the lock. `work` is given the [`HeldLock`], and a writer asks it immediately before it
/// commits, so a holder whose lock was recovered by another process fails closed rather than overwriting what
/// that process wrote.
///
/// Legacy files, empty directories an older release may have made, and unknown owners fail closed until
/// explicitly recovered.
///
/// In TypeScript nothing can stop the work half way. Here a caller can drop it, and what `work` had not done
/// by then does not happen, so a writer whose steps belong together runs under [`orrery_base::finish`]. The
/// lock itself is safe either way: it is given up once every file call that was under way has ended.
pub async fn with_file_lock<T>(
    path: impl AsRef<str>,
    options: &FileLockOptions,
    work: impl AsyncFnOnce(&HeldLock) -> Result<T>,
) -> Result<T> {
    lock_at(&Place::here(), path.as_ref(), options, work).await
}

async fn lock_at<T>(
    place: &Place,
    lock: &str,
    options: &FileLockOptions,
    work: impl AsyncFnOnce(&HeldLock) -> Result<T>,
) -> Result<T> {
    // The boot id and this machine's tag are in the name as well as the contents: a name survives a power
    // loss that leaves the contents empty, so a torn token from an earlier boot of this machine can still be
    // judged (#1197). Without both, the name is the old one.
    let origin = match (&place.boot, &place.machine) {
        (Some(boot), Some(machine)) => format!("{boot}-{machine}-"),
        _ => String::new(),
    };
    let contender = Arc::new(Contender {
        place: place.clone(),
        lock: lock.to_owned(),
        token: format!("owner.{}.{origin}{}.json", process::pid(), crypto::random_uuid()),
        recovery: options.recovery,
    });
    let mut hold = Hold::new(contender.clone());
    if let Err(error) = acquire(&contender, &mut hold, options).await {
        hold.lock = false;
        return Err(error);
    }
    let token_path = contender.token_path();
    let held = HeldLock {
        lock: lock.into(),
        token: token_path.as_str().into(),
    };
    let result = beating(&token_path, work(&held)).await;
    hold.release().await?;
    result
}

async fn acquire(contender: &Arc<Contender>, hold: &mut Hold, options: &FileLockOptions) -> Result<()> {
    let (place, lock) = (&contender.place, contender.lock.as_str());
    let timeout_ms = options.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS);
    let deadline = date::now() + timeout_ms;
    let mut backoff = 1.0;
    // One more try is made after the deadline, for a lock that is free by then.
    let mut retried = false;
    let mut watch = HolderWatch::new();
    contender.sweep().await?;
    loop {
        let mut holder = json!({ "pid": process::pid(), "at": date::now(), "host": place.hostname });
        if let Some(domain) = &place.domain {
            holder["domain"] = json!(domain);
        }
        if let Some(machine) = &place.machine {
            holder["machine"] = json!(machine);
        }
        holder["beat"] = json!(LOCK_HEARTBEAT_MS);
        // No callback runs before the token is published.
        if hold.take(js_json::stringify(&holder), deadline).await? {
            return Ok(());
        }
        let taking = date::now() < deadline;
        if remove_dead_owner(contender, options).await? && (taking || !retried) {
            retried |= !taking;
            continue;
        }
        watch.look(lock).await;
        if date::now() >= deadline {
            let mut message = format!("lock {lock} still held after {timeout_ms}ms");
            match fs::readdir(lock).await.map_or(1, |names| names.len()) {
                0 => message.push_str(
                    ". It is an empty directory, which names no holder: a process may have been ended while taking \
                     it. Stop every Orrery process that uses it, then remove that empty directory and try again",
                ),
                1 => {}
                entries => message.push_str(&format!(
                    ". It holds {entries} entries instead of one owner record, so its holder cannot be told and it is \
                     never cleared: a power loss may have interrupted several processes taking it. Do not remove any \
                     of them while a process they name may be running. Stop every Orrery process that uses this \
                     store, on every machine, then remove that whole lock directory and try again \
                     (docs/storage/file-locks.md, \"Recovering a lock by hand\")"
                )),
            }
            let mut details = Map::new();
            details.insert("path".to_owned(), json!(lock));
            details.insert("timeoutMs".to_owned(), json!(timeout_ms));
            details.insert("holder".to_owned(), watch.evidence(place, lock).await);
            return Err(OrreryError::new(ErrorCode::StoreLockTimeout, message).with_details(Value::Object(details)));
        }
        tokio::time::sleep(Duration::from_secs_f64((backoff + crypto::random() * backoff) / 1000.0)).await;
        backoff = f64::min(backoff * 2.0, MAX_BACKOFF_MS);
    }
}

/// Runs `work` with the heartbeat (#103) beside it: touch our own token so a contender that cannot probe our
/// pid (another host or pid namespace) can still see that we are alive. It is evidence for a person, never a
/// lease: no contender takes a lock because a heartbeat stopped. A touch that finds the token gone (recovered
/// by hand) is ignored here; [`HeldLock`] is what refuses the commit.
///
/// At most one touch is in flight: a tick that finds one still running (a slow filesystem) is skipped, so
/// touches never queue up and release waits for at most that one.
async fn beating<T>(token: &str, work: impl Future<Output = T>) -> T {
    let every = Duration::from_millis(LOCK_HEARTBEAT_MS);
    let mut beat = tokio::time::interval_at(Instant::now() + every, every);
    beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut touching: Option<Pin<Box<dyn Future<Output = ()> + '_>>> = None;
    let mut work = std::pin::pin!(work);
    let result = loop {
        let step = tokio::select! {
            result = &mut work => ControlFlow::Break(result),
            () = async { if let Some(touch) = &mut touching { touch.await } }, if touching.is_some() => {
                ControlFlow::Continue(false)
            }
            _ = beat.tick() => ControlFlow::Continue(true),
        };
        match step {
            ControlFlow::Break(result) => break result,
            ControlFlow::Continue(false) => touching = None,
            ControlFlow::Continue(true) if touching.is_none() => touching = Some(Box::pin(touch(token))),
            ControlFlow::Continue(true) => {}
        }
    };
    if let Some(touch) = touching {
        touch.await;
    }
    result
}

async fn touch(token: &str) {
    let now = date::now() as f64 / 1000.0;
    let _ = fs::utimes(token, now, now).await;
}

/// The owner token of a lock directory that holds exactly one.
async fn only_token(lock: &str) -> SysResult<Option<String>> {
    let mut names = fs::readdir(lock).await?;
    let name = names.pop().filter(|_| names.is_empty());
    Ok(name.filter(|name| is_token(name)))
}

/// `Number.isInteger(value) && value > 0`. A number too large to be a pid stays one that nobody has.
fn pid_in(value: Option<&Value>) -> Option<i64> {
    let value = value?.as_f64().filter(|value| number::is_integer(*value))?;
    Some(value as i64)
}

/// Clears a lock whose holder is gone; true when the caller should try to take it at once.
async fn remove_dead_owner(contender: &Arc<Contender>, options: &FileLockOptions) -> Result<bool> {
    let contender = contender.clone();
    let (removed, holder) = fs::blocking(move || contender.remove_dead_owner()).await?;
    if let (Some(holder), Some(on_broken)) = (holder, &options.on_broken) {
        on_broken(holder);
    }
    Ok(removed)
}

/// What a lock directory, or a claim, says about its holder.
#[derive(Debug, PartialEq)]
enum Judged {
    /// It holds nothing or is not there.
    Empty,
    /// The contents of its token do not parse, and the name proves nothing.
    Torn,
    /// It may be alive, or cannot be judged.
    Live,
    /// Only on proof.
    Gone { token: String, holder: Option<LockHolder> },
}

impl Contender {
    fn judge(&self, dir: &str) -> SysResult<Judged> {
        let (place, provable) = (&self.place, self.recovery == Recovery::Provable);
        let mut names = match fs::sync::readdir(dir) {
            Err(error) if error.is("ENOENT") => return Ok(Judged::Empty),
            Err(error) if error.is("ENOTDIR") || sharing(place.windows, &error) => return Ok(Judged::Live),
            names => names?,
        };
        let Some(token) = names.pop() else {
            return Ok(Judged::Empty);
        };
        if !names.is_empty() || !is_token(&token) {
            return Ok(Judged::Live);
        }
        let text = match fs::sync::read_text(path::join(&[dir, &token])) {
            Err(error) if error.is("ENOENT") => return Ok(Judged::Empty),
            Err(error) if error.is("EISDIR") || sharing(place.windows, &error) => return Ok(Judged::Live),
            Err(_) if is_unlisted(dir, &token) => return Ok(Judged::Empty),
            text => text?,
        };
        let raw = match js_json::parse(&text) {
            Ok(Value::Object(raw)) => raw,
            // A record that is not a plain object names no holder: fail closed, never throw.
            Ok(_) => return Ok(Judged::Live),
            // A token torn by a power loss (often zero bytes: its data never reached the disk) names no holder.
            // Only one whose name records an earlier boot is provably dead; an empty directory, or a torn token
            // with no boot in its name, stays closed.
            Err(SyntaxError { .. }) => {
                if provable || !from_earlier_boot(place, &token, None) {
                    return Ok(Judged::Torn);
                }
                return Ok(Judged::Gone { token, holder: None });
            }
        };
        let domain = raw.get("domain");
        if provable {
            let ours = place.domain.as_deref();
            if ours.is_none() || domain.and_then(Value::as_str) != ours {
                return Ok(Judged::Live);
            }
        }
        if raw.get("host").and_then(Value::as_str) != Some(&place.hostname) {
            return Ok(Judged::Live);
        }
        let Some(pid) = pid_in(raw.get("pid")).filter(|pid| *pid > 0) else {
            return Ok(Judged::Live);
        };
        let Some(at) = raw.get("at").and_then(Value::as_f64).filter(|at| at.is_finite()) else {
            return Ok(Judged::Live);
        };
        // A pid from an earlier boot names nobody we can probe: it is dead, whatever runs under it now.
        let recorded = Recorded {
            domain,
            machine: raw.get("machine"),
        };
        let earlier = !provable && from_earlier_boot(place, &token, Some(&recorded));
        // A pid from another pid namespace, or from another machine that shares this host name, cannot be
        // probed from here either, and its holder may well be alive (#103): it is left for a person, like a
        // holder on another host.
        if !earlier && (domain_of(place, domain) != Domain::Same || process::alive(pid)) {
            return Ok(Judged::Live);
        }
        let holder = Some(LockHolder { pid, at });
        Ok(Judged::Gone { token, holder })
    }
}

/// Watches one lock's owner token between attempts, with this process's monotonic clock.
struct HolderWatch {
    token: Option<String>,
    mtime_ns: Option<i128>,
    since: Instant,
    changed_at: Option<Instant>,
}

impl HolderWatch {
    fn new() -> Self {
        Self {
            token: None,
            mtime_ns: None,
            since: Instant::now(),
            changed_at: None,
        }
    }

    async fn look(&mut self, lock: &str) {
        let seen = Self::read(lock).await;
        let (token, mtime_ns) = seen.map_or((None, None), |(token, mtime)| (Some(token), Some(mtime)));
        if token != self.token {
            // A new holder (or none): start watching afresh.
            self.token = token;
            self.mtime_ns = mtime_ns;
            self.changed_at = None;
            self.since = Instant::now();
        } else if token.is_some() && mtime_ns != self.mtime_ns {
            self.mtime_ns = mtime_ns;
            self.changed_at = Some(Instant::now());
        }
    }

    async fn read(lock: &str) -> Option<(String, i128)> {
        let token = only_token(lock).await.ok()??;
        let stat = fs::stat(path::join(&[lock, &token])).await.ok()?;
        Some((token, stat.mtime_ns))
    }

    /// What a contender that timed out saw of the holder, in `details.holder` of `STORE_LOCK_TIMEOUT`. It is
    /// evidence for a person, never a reason to take the lock: nothing here is acted on by age. Whatever it
    /// cannot read is `unknown`, so the typed timeout always reaches the caller.
    ///
    /// - `where`: `"here"` this host name and pid namespace (a live pid, or one whose death could not be
    ///   proven); `"other-namespace"` this host name and boot but another pid namespace (a container);
    ///   `"other-machine"` this host name but another kernel boot that is not provably an earlier boot of
    ///   this machine; `"other-host"` another host name; `"unknown"` no readable token (empty, torn, or more
    ///   than one entry) or a token with no host.
    /// - `heartbeat`: `"beating"` the token's time moved within the last `LOCK_SILENT_AFTER_MS` of watching;
    ///   `"silent"` it stood still for at least that long; `"not-watched"` the wait was too short to tell;
    ///   `"none"` the holder does not beat (a version before #103, or no token).
    async fn evidence(&self, place: &Place, lock: &str) -> Value {
        let now = Instant::now();
        let watched_ms = ((now - self.since).as_secs_f64() * 1000.0).round() as i64;
        let mut unknown = json!({ "where": "unknown", "heartbeat": "none", "watchedMs": watched_ms });
        let Some(token) = &self.token else { return unknown };
        let text = fs::read_text(path::join(&[lock, token])).await;
        // Only a plain object is a holder record; anything else (null, a number, an array) is malformed and
        // stays unknown evidence.
        let Some(Value::Object(raw)) = text.ok().and_then(|text| js_json::parse(&text).ok()) else {
            unknown["token"] = json!(token);
            return unknown;
        };
        let host = raw.get("host").and_then(Value::as_str);
        let pid = raw
            .get("pid")
            .filter(|pid| pid.as_f64().is_some_and(number::is_integer));
        let whereabouts = match host {
            None => "unknown",
            Some(host) if host != place.hostname => "other-host",
            Some(_) => match domain_of(place, raw.get("domain")) {
                Domain::Same => "here",
                Domain::OtherNamespace => "other-namespace",
                Domain::OtherMachine => "other-machine",
            },
        };
        let silent_after = Duration::from_millis(LOCK_SILENT_AFTER_MS);
        let heartbeat = if raw.get("beat").and_then(Value::as_f64).is_none() {
            "none"
        } else if self.changed_at.is_some_and(|at| now - at < silent_after) {
            "beating"
        } else if now - self.changed_at.unwrap_or(self.since) >= silent_after {
            "silent"
        } else {
            "not-watched"
        };
        let mut seen = Map::new();
        seen.insert("token".to_owned(), json!(token));
        if let Some(host) = host {
            seen.insert("host".to_owned(), json!(host));
        }
        if let Some(pid) = pid {
            seen.insert("pid".to_owned(), pid.clone());
        }
        seen.insert("where".to_owned(), json!(whereabouts));
        seen.insert("heartbeat".to_owned(), json!(heartbeat));
        seen.insert("watchedMs".to_owned(), json!(watched_ms));
        Value::Object(seen)
    }
}

/// What [`break_if_stale`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Broken {
    /// It was stale and is now gone.
    Broken,
    /// There was nothing to break, or the file we moved turned out to belong to a live successor and was put
    /// back.
    Gone,
    /// The holder is still good and the caller should wait. Only this means "do not retry yet".
    Live,
}

/// Remove the holder file at `path` when `stale(contents, mtime_ms)` says its holder is gone. Lease-record
/// helper only: callers MUST serialize every mutation with [`with_file_lock`]. The rename/inode check alone
/// does not exclude a delayed competing remover.
pub async fn break_if_stale(path: impl AsRef<str>, stale: impl FnOnce(&str, f64) -> bool) -> Result<Broken> {
    break_with(cfg!(windows), path.as_ref(), stale).await
}

async fn break_with(windows: bool, path: &str, stale: impl FnOnce(&str, f64) -> bool) -> Result<Broken> {
    // One handle for both, so the holder we judge is the inode we later compare against.
    let read = async {
        let handle = fs::open(path, OpenFlags::R).await?;
        let read = async { Ok::<_, NodeError>((handle.stat().await?, handle.read_text().await?)) }.await;
        handle.close().await?;
        read
    };
    let (stat, text) = match read.await {
        Ok(read) => read,
        Err(error) if error.is("ENOENT") => return Ok(Broken::Gone),
        // Windows can deny an open while another handle's delete is still pending. An unreadable lock is not
        // evidence of a dead owner: keep waiting under acquire's existing bounded backoff instead of failing
        // a healthy contender.
        Err(error) if sharing(windows, &error) => return Ok(Broken::Live),
        Err(error) => return Err(error.into()),
    };
    if !stale(&text, stat.mtime_ms()) {
        return Ok(Broken::Live);
    }
    let doomed = format!("{path}.stale.{}.{}", process::pid(), crypto::random_uuid());
    match fs::rename(path, &doomed).await {
        Err(error) if error.is("ENOENT") => return Ok(Broken::Gone),
        result => result?,
    }
    let moved = fs::stat(&doomed).await?.ino;
    if moved != stat.ino {
        // Another waiter broke the stale lock first and a new holder linked its own before our rename: the
        // file we moved is live. Put it back; if a third party has taken the path in the meantime there is
        // nothing left to restore to.
        match fs::link(&doomed, path).await {
            Err(error) if error.is("EEXIST") => {}
            result => result?,
        }
        let _ = fs::unlink(&doomed).await;
        return Ok(Broken::Gone);
    }
    let _ = fs::unlink(&doomed).await;
    Ok(Broken::Broken)
}

/// The `{ pid, at }` a lock file names, or `None` when the contents are not ours to read.
pub fn parse_lock_holder(text: &str) -> Option<LockHolder> {
    let raw = js_json::parse(text).ok()?;
    let number = |name: &str| raw.get(name).and_then(Value::as_f64);
    Some(LockHolder {
        pid: number("pid")? as i64,
        at: number("at")?,
    })
}

#[cfg(test)]
#[path = "file_lock_tests.rs"]
mod tests;
