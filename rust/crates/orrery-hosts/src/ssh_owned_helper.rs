//! The client side of the `python3` helper Orrery runs on an SSH host for its own `fs/*` I/O
//! (#1032, `ssh_owned_helper_script`): one persistent session per host, closed when idle, like the
//! SFTP session.
//!
//! - A host where the helper cannot run (`python3` is not found, exit 127, or the helper says it is
//!   not usable there) is remembered as having none for `retry_ms`, and its I/O goes the SFTP way
//!   (`ssh_owned_fs`). Any other failure to start, a dropped session or a missed deadline fails the
//!   call: it is never taken as "no helper".
//! - A request that is under way when the session drops or misses its deadline is never sent again:
//!   a write's effect is then unknown.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::child_process::{StdinQueue, read_text};
use orrery_base::error::JsonObject;
use orrery_base::{
    ChildProcess, OrreryError, Promise, Resolver, Result, Signal, SpawnError, Timeout, json, system_clock,
};
use orrery_contracts::agents::{
    BoundReadOptions, OwnedFsBinding, OwnedFsFailedWithoutEffect, OwnedFsNotDispatched, OwnedFsTarget, OwnedFsTooLarge,
    StderrTail, mark_host_file_missing,
};
use orrery_js::{buffer, json as text, string};
use serde_json::Value;

use crate::ssh_owned_helper_script::{OWNED_FS_HELPER_BOOTSTRAP, OWNED_FS_HELPER_SCRIPT};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwnedHelperError {
    /// The helper cannot run on this host: its I/O goes the SFTP way.
    Unavailable(String),
    /// The helper session failed (could not start, dropped, or missed a deadline). `sent` says
    /// whether the request had been sent: one that was may have had its effect.
    Connection { message: String, sent: bool },
}

impl OwnedHelperError {
    pub(crate) fn connection(message: impl Into<String>) -> Self {
        OwnedHelperError::Connection {
            message: message.into(),
            sent: false,
        }
    }

    fn message(&self) -> &str {
        match self {
            OwnedHelperError::Unavailable(message) | OwnedHelperError::Connection { message, .. } => message,
        }
    }
}

impl fmt::Display for OwnedHelperError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for OwnedHelperError {}

impl From<OwnedHelperError> for OrreryError {
    fn from(error: OwnedHelperError) -> Self {
        OrreryError::foreign(error)
    }
}

pub struct OwnedHelperOptions {
    /// Starts the process that carries the helper: `ssh … -- exec python3 -I -u -c <bootstrap>`.
    pub start: Rc<dyn Fn() -> std::result::Result<ChildProcess, SpawnError>>,
    /// Deadline for the hello and for each request.
    pub request_timeout_ms: u64,
    pub idle_ms: u64,
    pub retry_ms: i64,
}

type Answer<T> = std::result::Result<T, OwnedHelperError>;

struct Pending {
    reply: Resolver<Answer<JsonObject>>,
    _deadline: Timeout,
}

struct Session {
    child: ChildProcess,
    stdin: StdinQueue,
    ready: Promise<Answer<()>>,
    /// Settles `ready`: by the hello, or by a failure while it is still awaited.
    hello: Resolver<Answer<()>>,
    /// The hello's deadline, until it comes.
    hello_deadline: RefCell<Option<Timeout>>,
    said_hello: Cell<bool>,
    pending: RefCell<IndexMap<i64, Pending>>,
    failure: RefCell<Option<OwnedHelperError>>,
}

/// The remote shell command that runs the helper.
pub fn owned_helper_command(quote: fn(&str) -> String) -> String {
    format!("exec python3 -I -u -c {}", quote(OWNED_FS_HELPER_BOOTSTRAP))
}

struct Inner {
    options: OwnedHelperOptions,
    session: RefCell<Option<Rc<Session>>>,
    unavailable_until: Cell<i64>,
    next_id: Cell<i64>,
    active: Cell<usize>,
    idle: RefCell<Option<Timeout>>,
}

#[derive(Clone)]
pub struct OwnedHelper(Rc<Inner>);

/// One request under way. The idle time counts from the end of the last one.
struct Active<'a>(&'a OwnedHelper);

impl Drop for Active<'_> {
    fn drop(&mut self) {
        let active = &self.0.0.active;
        active.set(active.get() - 1);
        if active.get() == 0 {
            self.0.arm_idle();
        }
    }
}

impl OwnedHelper {
    pub fn new(options: OwnedHelperOptions) -> Self {
        OwnedHelper(Rc::new(Inner {
            options,
            session: RefCell::default(),
            unavailable_until: Cell::new(0),
            next_id: Cell::new(1),
            active: Cell::new(0),
            idle: RefCell::default(),
        }))
    }

    /// Whether the helper is known not to run here right now.
    pub fn unavailable(&self) -> bool {
        system_clock().now() < self.0.unavailable_until.get()
    }

    pub fn close(&self) {
        let session = self.0.session.take();
        if let Some(session) = session {
            self.fail(&session, OwnedHelperError::connection("the helper session was closed"));
        }
    }

    /// One request. Fails with `Unavailable` when the helper cannot run on this host (nothing was
    /// sent), with `Connection` when the session failed.
    pub async fn request(&self, op: &str, body: Value) -> Answer<JsonObject> {
        if self.unavailable() {
            let message = "python3 is not available on this host";
            return Err(OwnedHelperError::Unavailable(message.to_owned()));
        }
        self.0.active.set(self.0.active.get() + 1);
        self.0.idle.take();
        let _active = Active(self);
        let session = self.current()?;
        session.ready.clone().await?;
        self.send(&session, op, body)?.await
    }

    fn arm_idle(&self) {
        if self.0.session.borrow().is_none() {
            return;
        }
        let helper = self.clone();
        let idle = Timeout::new(self.0.options.idle_ms, move || {
            if helper.0.active.get() == 0 {
                helper.close();
            }
        });
        *self.0.idle.borrow_mut() = Some(idle);
    }

    fn current(&self) -> Answer<Rc<Session>> {
        if let Some(session) = &*self.0.session.borrow()
            && session.failure.borrow().is_none()
        {
            return Ok(session.clone());
        }
        let child = (self.0.options.start)()
            .map_err(|error| OwnedHelperError::connection(format!("cannot start ssh: {error}")))?;
        let tail = Rc::new(RefCell::new(StderrTail::new(10)));
        let stderr_ended = read_text(child.take_stderr(), {
            let tail = tail.clone();
            move |text| tail.borrow_mut().push(text)
        });
        let (ready, hello) = Promise::with_resolver();
        let stdin = StdinQueue::new(child.take_stdin());
        stdin.write(format!("{}\n", OWNED_FS_HELPER_SCRIPT.len()));
        stdin.write(OWNED_FS_HELPER_SCRIPT);
        let session = Rc::new(Session {
            stdin,
            ready,
            hello,
            hello_deadline: RefCell::default(),
            said_hello: Cell::new(false),
            pending: RefCell::default(),
            failure: RefCell::default(),
            child,
        });
        *self.0.session.borrow_mut() = Some(session.clone());
        *session.hello_deadline.borrow_mut() =
            Some(self.deadline(&session, |ms| format!("the helper did not start within {ms} ms")));
        let stdout_ended = read_text(session.child.take_stdout(), {
            let (helper, session) = (self.clone(), session.clone());
            let mut buffered = String::new();
            let mut refused = false;
            move |chunk| {
                buffered.push_str(chunk);
                while !refused && let Some(at) = buffered.find('\n') {
                    let line: String = buffered.drain(..=at).collect();
                    if let Err(error) = helper.on_line(&session, &line[..at]) {
                        refused = true;
                        helper.fail(&session, error);
                    }
                }
            }
        });
        let (helper, watched) = (self.clone(), session.clone());
        orrery_base::spawn(async move {
            let exit = watched.child.exited().await;
            stdout_ended.await;
            stderr_ended.await;
            let why = match tail.borrow().text() {
                text if text.is_empty() => text,
                text => format!(": {text}"),
            };
            // A login shell's "command not found": the helper cannot run here.
            if !watched.said_hello.get() && exit.code == Some(127) {
                helper.mark_unavailable();
                let message = format!("python3 is not available on this host{why}");
                return helper.fail(&watched, OwnedHelperError::Unavailable(message));
            }
            let message = format!("the helper session ended ({}){why}", exit.describe());
            helper.fail(&watched, OwnedHelperError::connection(message));
        });
        Ok(session)
    }

    fn deadline(&self, session: &Rc<Session>, message: impl FnOnce(u64) -> String + 'static) -> Timeout {
        let (helper, session) = (self.clone(), Rc::downgrade(session));
        let ms = self.0.options.request_timeout_ms;
        Timeout::new(ms, move || {
            if let Some(session) = session.upgrade() {
                helper.fail(&session, OwnedHelperError::connection(message(ms)));
            }
        })
    }

    /// Take one line of the helper's output. An error ends the session.
    fn on_line(&self, session: &Session, line: &str) -> Answer<()> {
        let message =
            text::parse(line).map_err(|_| OwnedHelperError::connection("the helper sent a line that is not JSON"))?;
        if !message.is_object() && !message.is_array() {
            return Err(OwnedHelperError::connection(
                "the helper sent a line that is not a message",
            ));
        }
        if !session.said_hello.replace(true) {
            session.hello_deadline.take();
            if message["hello"] != 1 {
                return Err(OwnedHelperError::connection("the helper did not say hello"));
            }
            if message["usable"] != true {
                self.mark_unavailable();
                let message = "the helper cannot bind I/O on this host (no dir_fd or O_NOFOLLOW)";
                return Err(OwnedHelperError::Unavailable(message.to_owned()));
            }
            session.hello.resolve(Ok(()));
            return Ok(());
        }
        let id = message.get("id");
        let pending = id
            .and_then(Value::as_i64)
            .and_then(|id| session.pending.borrow_mut().shift_remove(&id));
        match (pending, message) {
            (Some(pending), Value::Object(message)) => pending.reply.resolve(Ok(message)),
            (_, message) => {
                let id = message
                    .get("id")
                    .map_or_else(|| "undefined".to_owned(), text::stringify);
                let message = format!("the helper answered unknown request {id}");
                return Err(OwnedHelperError::connection(message));
            }
        }
        Ok(())
    }

    fn mark_unavailable(&self) {
        let until = system_clock().now() + self.0.options.retry_ms;
        self.0.unavailable_until.set(until);
    }

    fn send(&self, session: &Rc<Session>, op: &str, body: Value) -> Answer<Promise<Answer<JsonObject>>> {
        if let Some(failure) = &*session.failure.borrow() {
            return Err(failure.clone());
        }
        let id = self.0.next_id.replace(self.0.next_id.get() + 1);
        let (answer, reply) = Promise::with_resolver();
        let named = op.to_owned();
        let deadline = self.deadline(session, move |ms| {
            format!("the helper did not answer {named} within {ms} ms")
        });
        let pending = Pending {
            reply,
            _deadline: deadline,
        };
        session.pending.borrow_mut().insert(id, pending);
        let mut request = body;
        request["op"] = op.into();
        request["id"] = id.into();
        session.stdin.write(format!("{}\n", text::stringify(&request)));
        Ok(answer)
    }

    /// Fail the session: every waiter settles with `error`, and the process is stopped.
    fn fail(&self, session: &Rc<Session>, error: OwnedHelperError) {
        if session.failure.borrow().is_some() {
            return;
        }
        *session.failure.borrow_mut() = Some(error.clone());
        session.hello_deadline.take();
        for (_, pending) in session.pending.take() {
            pending.reply.resolve(Err(OwnedHelperError::Connection {
                message: error.message().to_owned(),
                sent: true,
            }));
        }
        session.hello.resolve(Err(error));
        let current = self
            .0
            .session
            .borrow()
            .as_ref()
            .is_some_and(|own| Rc::ptr_eq(own, session));
        if current {
            self.0.session.take();
        }
        session.child.kill(Signal::TERM);
        session.stdin.destroy();
    }
}

/// What a bound operation through the helper fails with, by the code it answered.
fn refused(reply: JsonObject) -> Result<JsonObject> {
    let Some(code) = reply.get("code") else {
        return Ok(reply);
    };
    let message = reply.get("message").and_then(Value::as_str);
    let message = message.unwrap_or("the helper refused the operation").to_owned();
    Err(match code.as_i64() {
        Some(1) => OwnedFsNotDispatched(message).into(),
        Some(2) => {
            let original = OrreryError::plain(message);
            OwnedFsFailedWithoutEffect { original }.into()
        }
        _ => OrreryError::plain(message),
    })
}

fn binding_json(binding: &OwnedFsBinding) -> Value {
    json!({
        "io": binding.io,
        "exists": binding.exists,
        "anchor": binding.anchor,
        "identity": binding.identity,
    })
}

fn binding_of(value: Option<&Value>) -> Option<OwnedFsBinding> {
    let value = value?;
    let text = |name: &str| Some(value.get(name)?.as_str()?.to_owned());
    Some(OwnedFsBinding {
        io: text("io")?,
        exists: value.get("exists")?.as_bool()?,
        anchor: text("anchor")?,
        identity: text("identity")?,
    })
}

/// Resolve on the host and bind what is there (`bind_owned_fs`); the binding is `None` when nothing
/// can be bound.
pub async fn helper_resolve(
    h: &OwnedHelper,
    path: &str,
    roots: &[String],
) -> Result<(OwnedFsTarget, Option<OwnedFsBinding>)> {
    let reply = refused(h.request("resolve", json!({ "path": path, "roots": roots })).await?)?;
    let target = reply.get("target").unwrap_or(&Value::Null);
    let text = |name: &str| target.get(name).and_then(Value::as_str);
    match (target.get("ok").and_then(Value::as_bool), text("reason")) {
        (Some(true), _) => {
            if let (Some(io), Some(as_written)) = (text("io"), text("asWritten")) {
                let target = OwnedFsTarget::Inside {
                    io: io.to_owned(),
                    as_written: as_written.to_owned(),
                };
                return Ok((target, binding_of(reply.get("binding"))));
            }
        }
        (Some(false), Some("outside")) => return Ok((OwnedFsTarget::Outside, None)),
        (Some(false), Some("unresolvable")) => return Ok((OwnedFsTarget::Unresolvable, None)),
        _ => {}
    }
    Err(OwnedHelperError::connection("the helper answered resolve with something else").into())
}

pub async fn helper_still_bound(h: &OwnedHelper, path: &str, binding: &OwnedFsBinding) -> Result<bool> {
    let body = json!({ "path": path, "binding": binding_json(binding) });
    let reply = refused(h.request("stillBound", body).await?)?;
    Ok(reply.get("bound") == Some(&Value::Bool(true)))
}

pub async fn helper_read(h: &OwnedHelper, binding: &OwnedFsBinding, options: BoundReadOptions) -> Result<String> {
    let mut body = json!({ "binding": binding_json(binding) });
    if options.single_link {
        body["singleLink"] = true.into();
    }
    if let Some(max) = options.max_bytes {
        body["maxBytes"] = max.into();
    }
    let reply = refused(h.request("read", body).await?)?;
    let says = |name: &str| reply.get(name) == Some(&Value::Bool(true));
    if says("missing") {
        let missing = OrreryError::plain(format!("no such file: {}", binding.io));
        return Err(mark_host_file_missing(missing));
    }
    if says("tooLarge") {
        return Err(OwnedFsTooLarge("the file is larger than a read takes".to_owned()).into());
    }
    match reply.get("content").and_then(Value::as_str) {
        Some(content) => Ok(buffer::to_utf8(&buffer::from_base64(content))),
        None => Err(OwnedHelperError::connection("the helper answered read without content").into()),
    }
}

/// Write through the helper. A session that fails while the write is under way leaves its effect
/// unknown: that error is not one of the "nothing changed" classes.
pub async fn helper_write(h: &OwnedHelper, binding: &OwnedFsBinding, content: &str) -> Result<()> {
    let content = buffer::to_base64(string::to_utf8(content).as_bytes());
    let body = json!({ "binding": binding_json(binding), "content": content });
    let reply = h.request("write", body).await.map_err(|error| match error {
        // Never sent (the session could not start, or the helper cannot run here): nothing changed.
        OwnedHelperError::Unavailable(_) | OwnedHelperError::Connection { sent: false, .. } => {
            let original = error.into();
            OwnedFsFailedWithoutEffect { original }.into()
        }
        OwnedHelperError::Connection { sent: true, .. } => OrreryError::from(error),
    })?;
    refused(reply).map(drop)
}

#[cfg(all(test, unix))]
#[path = "ssh_owned_helper_tests.rs"]
mod tests;
