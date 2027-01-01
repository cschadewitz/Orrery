//! The channel a native pre-tool hook hands tool-call telemetry to Orrery through (#1000).
//!
//! The hook runs under the agent's runtime, so it gets no access to Orrery's store. Instead:
//!
//! 1. Before the agent starts, Orrery creates an empty spool file, owner-only and exclusively, in
//!    the private directory it already keeps the hook's context file in
//!    ([`open_hook_telemetry_spool`]), and remembers which file it made (device and inode).
//!    That directory must be inside Orrery's agent-denied paths (`ProtectedPaths::no_access`), so
//!    no agent tool the hook or ACP guards may touch it; owner-only modes alone would not keep
//!    out a process of the same user.
//!    The path goes to the hook in its context. The option is off by default
//!    (`agents[].diagnostics.toolCalls`); with it off there is no spool and no path.
//! 2. The hook appends one JSON line per decided call with [`record_hook_telemetry`]: after
//!    its answer is decided and written, one `O_APPEND` write to a file that must already exist,
//!    never creating one and never following a link. It never fails and prints nothing, and the
//!    hook ignores its result, so recording can never change an answer or turn a block into an
//!    allow.
//! 3. Orrery drains the spool ([`HookTelemetrySource::drain`]) while the session runs and once
//!    more when it ends ([`HookTelemetrySource::finish`]), and hands each line that passes
//!    validation to the consumer it attached. The engine's consumer redacts, stamps and stores
//!    them.
//!
//! Every line is untrusted. The hook runs in the agent's process tree, so the agent can write
//! the spool too: a line is parsed strictly ([`parse_hook_telemetry_line`]), and one that is
//! too long, not JSON, or not a v1 line is dropped and counted. A spool replaced by another
//! file, a link, or something that is not a regular file is not read at all. Nothing in a line
//! says which run, session or step it belongs to; Orrery knows that from whose spool it is.
//! A spool must stay a regular, owner-only file of Orrery's user with one name; drains check that
//! every time, on the open handle.
//!
//! After a crash, spools are discarded, never ingested ([`sweep_hook_telemetry_spools`]): only
//! the process that made a spool knew whose it was.
//! What a line says the hook decided is stored as reported by the hook, never as observed.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::node_path::join;
use orrery_base::{ErrorCode, NodeError, OrreryError, Promise, Result};
use orrery_contracts::agents::{HookTelemetryConsumer, HookTelemetryDrainReport, HookTelemetrySource, ProtectedPaths};
use orrery_js::json::{self as js, stringify};
use orrery_js::{regexp, string};
use orrery_model::{HOOK_TELEMETRY_LINE_LIMIT, HOOK_TELEMETRY_LINE_VERSION, HookTelemetryLine};
use orrery_sys::fs::{OpenFlags, Stat, blocking, lstat, readdir, sync, unlink};
use orrery_sys::{crypto, process};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::permissions::{PathAccess, protected_path_for};

/// The most bytes a spool may hold. The hook stops appending past it; Orrery stops reading.
pub const HOOK_TELEMETRY_SPOOL_LIMIT: u64 = 4 * 1024 * 1024;

/// The most lines Orrery accepts from one spool. Later lines are counted and dropped.
pub const HOOK_TELEMETRY_SESSION_LINES: usize = 20_000;

/// How much of the spool is read at once.
const DRAIN_CHUNK: u64 = 256 * 1024;

const LINE_LIMIT: usize = HOOK_TELEMETRY_LINE_LIMIT as usize;

/// Which spool a hook may write: its path and the identity Orrery recorded when it made it
/// (device and inode, as decimal strings). This is what goes into the hook's context, as
/// `telemetry`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookTelemetryTarget {
    pub file: String,
    pub dev: String,
    pub ino: String,
}

/// Hook side: append one line to the spool. Never fails, prints nothing. Returns whether the line
/// was written; a hook must not act on the answer.
///
/// The spool must be exactly the file Orrery made: opened without following a link and without
/// waiting on a FIFO or device in its place (`O_NONBLOCK`, which only affects the open), and on the
/// open handle a regular file with Orrery's recorded device and inode, this user's, owner-only, with
/// one name. A missing or different spool, one past [`HOOK_TELEMETRY_SPOOL_LIMIT`], or a line over
/// `HOOK_TELEMETRY_LINE_LIMIT` skips the record. It never creates a file.
pub fn record_hook_telemetry<L: Serialize + ?Sized>(target: &HookTelemetryTarget, line: &L) -> bool {
    if !cfg!(unix) {
        return false;
    }
    let bytes = spool_line(line).into_bytes();
    if bytes.len() > LINE_LIMIT {
        return false;
    }
    let append = OpenFlags::WRONLY | OpenFlags::APPEND | OpenFlags::NOFOLLOW | OpenFlags::NONBLOCK;
    let Ok(spool) = sync::open(&target.file, append) else {
        return false;
    };
    // One write: an O_APPEND write this small lands whole, after every earlier one.
    spool
        .stat()
        .is_ok_and(|stat| writable_spool(&stat, target, bytes.len()))
        && spool.write(&bytes, None).is_ok_and(|written| written == bytes.len())
}

fn spool_line<L: Serialize + ?Sized>(line: &L) -> String {
    let mut text = stringify(line);
    text.push('\n');
    text
}

/// Whether the open file is Orrery's spool, private, with room for `size` more bytes.
fn writable_spool(stat: &Stat, target: &HookTelemetryTarget, size: usize) -> bool {
    stat.is_file()
        && stat.dev.to_string() == target.dev
        && stat.ino.to_string() == target.ino
        && not_private(stat).is_none()
        && stat.nlink == 1
        && stat.size + size as u64 <= HOOK_TELEMETRY_SPOOL_LIMIT
}

/// A value in a call's input longer than this, encoded, is left out of a line that would not fit.
const INPUT_VALUE_KEEP: usize = 512;

/// Hook side: the line as it will fit in `HOOK_TELEMETRY_LINE_LIMIT`, or `None` when even its bare
/// fields do not. Whatever does not fit is left out whole, never cut: a cut value could end inside
/// a secret that Orrery would then not recognize to redact. In order, it leaves out the input's
/// long values, then the title, then the whole input, each replaced by a short note that says what
/// was left out and how long it was.
pub fn fit_hook_telemetry_line(mut line: HookTelemetryLine) -> Option<HookTelemetryLine> {
    let fits = |line: &HookTelemetryLine| spool_line(line).len() <= LINE_LIMIT;
    let note = |length: usize| format!("[left out: {length} characters]");
    if fits(&line) {
        return Some(line);
    }
    let input_length = line.input.as_ref().map(encoded_length);
    if let Some(Value::Object(input)) = &mut line.input {
        for value in input.values_mut() {
            let length = encoded_length(value);
            if length > INPUT_VALUE_KEEP {
                *value = note(length).into();
            }
        }
        if fits(&line) {
            return Some(line);
        }
    }
    if let Some(title) = &mut line.title {
        *title = note(string::len(title));
        if fits(&line) {
            return Some(line);
        }
    }
    if let Some(length) = input_length {
        line.input = Some(note(length).into());
        if fits(&line) {
            return Some(line);
        }
    }
    None
}

fn encoded_length(value: &Value) -> usize {
    string::len(&stringify(value))
}

/// Parse one spool line; `None` when it is not a valid line (`HookTelemetryLineSchema`).
pub fn parse_hook_telemetry_line(line: &str) -> Option<HookTelemetryLine> {
    const TEXTS: [&str; 7] = ["at", "tool", "toolUseId", "kind", "title", "rule", "hookError"];
    /// A latency longer than this is not a hook that answered in time; it is a broken line.
    const LATENCY_LIMIT_MS: f64 = (24 * 60 * 60 * 1000) as f64;
    // `z.string().datetime({ offset: true })`.
    let time = regexp!(
        r"^(?:(?:\d\d[2468][048]|\d\d[13579][26]|\d\d0[48]|[02468][048]00|[13579][26]00)-02-29|\d{4}-(?:(?:0[13578]|1[02])-(?:0[1-9]|[12]\d|3[01])|(?:0[469]|11)-(?:0[1-9]|[12]\d|30)|(?:02)-(?:0[1-9]|1\d|2[0-8])))T(?:(?:[01]\d|2[0-3]):[0-5]\d:[0-5]\d(?:\.\d+)?(?:Z|([+-](?:[01]\d|2[0-3]):[0-5]\d)))$"
    );
    if line.len() + 1 > LINE_LIMIT {
        return None;
    }
    let raw = js::parse(line).ok()?;
    // Strict: Orrery says where a record belongs, so a line with a field of its own is not a line.
    let valid = raw.as_object()?.iter().all(|(name, value)| match name.as_str() {
        "v" => value.as_i64() == Some(HOOK_TELEMETRY_LINE_VERSION),
        "input" | "decision" => true,
        "latencyMs" => value.as_f64().is_some_and(|ms| (0.0..=LATENCY_LIMIT_MS).contains(&ms)),
        name => TEXTS.contains(&name) && value.is_string(),
    });
    if !valid || raw.get("v").is_none() {
        return None;
    }
    let line: HookTelemetryLine = js::from_value(raw).ok()?;
    (time.test(&line.at) && !line.tool.is_empty()).then_some(line)
}

pub struct OpenHookTelemetrySpoolOptions {
    /// Orrery's private directory for the session's hook files. It must be inside one of
    /// `protected_paths.no_access` (the store's `private-execution`, say), where no agent tool may
    /// read or write, and must be a real directory of this user, not open to group or others.
    pub dir: String,
    /// Orrery's protected paths, as the session is given them (C4-01).
    pub protected_paths: ProtectedPaths,
    /// Called with each drain's report when anything was rejected, dropped or refused.
    pub on_report: Option<Rc<dyn Fn(&HookTelemetryDrainReport)>>,
}

thread_local! {
    /// Spools this process made and has not finished: never swept.
    static LIVE_SPOOLS: RefCell<HashSet<String>> = RefCell::default();
}

/// Spools are POSIX only: their checks rest on `O_NOFOLLOW` and POSIX owners and modes, which
/// Windows does not have. There no spool is made, swept or written.
fn refuse_unsupported() -> Result<()> {
    if cfg!(unix) {
        return Ok(());
    }
    Err(OrreryError::new(
        ErrorCode::NotSupported,
        "tool-call diagnostics are not supported on Windows: Orrery cannot open their files there without following links",
    ))
}

/// Why a file or directory is not owner-only and this user's, or `None` when it is, as Orrery's own
/// private files and directories are.
fn not_private(stat: &Stat) -> Option<&'static str> {
    if process::getuid().is_some_and(|uid| uid != stat.uid) {
        return Some("is not owned by Orrery's user");
    }
    (cfg!(unix) && stat.mode & 0o077 != 0).then_some("is open to group or others")
}

async fn check_spool_dir(dir: &str, protected_paths: &ProtectedPaths) -> Result<()> {
    let denied = ProtectedPaths {
        no_access: protected_paths.no_access.clone(),
        ..ProtectedPaths::default()
    };
    let refused =
        |message: String| Err(OrreryError::new(ErrorCode::ConfigInvalid, message).with_details(json!({ "dir": dir })));
    if protected_path_for(dir, PathAccess::Read, Some(&denied), None).is_none() {
        return refused(format!(
            "tool-call telemetry spools go only in a directory agents may not access; {dir} is not one"
        ));
    }
    let stat = lstat(dir).await?;
    let why = if stat.is_directory() {
        not_private(&stat)
    } else {
        Some("is not a directory")
    };
    match why {
        Some(why) => refused(format!("tool-call telemetry spool directory {dir} {why}")),
        None => Ok(()),
    }
}

/// A session's spool. Clones are the same spool.
#[derive(Clone)]
pub struct HookTelemetrySpool(Rc<Spool>);

struct Spool {
    target: HookTelemetryTarget,
    made: (u64, u64),
    on_report: Option<Rc<dyn Fn(&HookTelemetryDrainReport)>>,
    consumer: RefCell<Option<HookTelemetryConsumer>>,
    reader: RefCell<Reader>,
    /// The drain that runs, or the last one that did. Each waits for the one before it.
    last: RefCell<Promise<HookTelemetryDrainReport>>,
    finished: RefCell<Option<Promise<HookTelemetryDrainReport>>>,
}

/// Orrery side: make a session's spool. Call it before the agent starts, and only when the
/// agent's `diagnostics.toolCalls` is `keep`.
pub async fn open_hook_telemetry_spool(options: OpenHookTelemetrySpoolOptions) -> Result<HookTelemetrySpool> {
    refuse_unsupported()?;
    check_spool_dir(&options.dir, &options.protected_paths).await?;
    // The pid names who may still be draining it, for the sweep after a crash.
    let name = format!("tool-calls-{}-{}.spool", process::pid(), crypto::random_uuid());
    let file = join(&[&options.dir, &name]);
    let made = blocking({
        let file = file.clone();
        move || {
            let flags = OpenFlags::WRONLY | OpenFlags::CREAT | OpenFlags::EXCL | OpenFlags::NOFOLLOW;
            sync::open_mode(&file, flags, 0o600)?.stat()
        }
    })
    .await
    .map_err(OrreryError::from)?;
    LIVE_SPOOLS.with_borrow_mut(|live| live.insert(file.clone()));
    Ok(HookTelemetrySpool(Rc::new(Spool {
        target: HookTelemetryTarget {
            file,
            dev: made.dev.to_string(),
            ino: made.ino.to_string(),
        },
        made: (made.dev, made.ino),
        on_report: options.on_report,
        consumer: RefCell::default(),
        reader: RefCell::default(),
        last: RefCell::new(Promise::resolved(HookTelemetryDrainReport::default())),
        finished: RefCell::default(),
    })))
}

impl HookTelemetrySpool {
    /// Absolute path of the spool: what goes into the hook's context.
    pub fn file(&self) -> &str {
        &self.0.target.file
    }

    /// The path and the identity Orrery made it with: what the hook's context carries.
    pub fn target(&self) -> &HookTelemetryTarget {
        &self.0.target
    }

    /// One drain after those before it. It goes on to its end whether or not anybody waits.
    fn serialized(&self, ending: bool) -> Promise<HookTelemetryDrainReport> {
        let spool = self.0.clone();
        let before = self.0.last.borrow().clone();
        let next = Promise::spawn(async move {
            before.await;
            let report = spool.once(ending).await;
            if (report.rejected > 0 || report.dropped > 0 || report.refused.is_some())
                && let Some(on_report) = &spool.on_report
            {
                on_report(&report);
            }
            report
        });
        *self.0.last.borrow_mut() = next.clone();
        next
    }
}

#[async_trait(?Send)]
impl HookTelemetrySource for HookTelemetrySpool {
    fn attach(&self, consumer: HookTelemetryConsumer) {
        *self.0.consumer.borrow_mut() = Some(consumer);
    }

    async fn drain(&self) -> HookTelemetryDrainReport {
        let finished = self.0.finished.borrow().clone();
        finished.unwrap_or_else(|| self.serialized(false)).await
    }

    async fn finish(&self) -> HookTelemetryDrainReport {
        let finished = self
            .0
            .finished
            .borrow_mut()
            .get_or_insert_with(|| {
                let last = self.serialized(true);
                let spool = self.0.clone();
                Promise::spawn(async move {
                    let report = last.await;
                    let file = &spool.target.file;
                    LIVE_SPOOLS.with_borrow_mut(|live| live.remove(file));
                    // Otherwise it is already gone, or not ours to remove.
                    if let Ok(stat) = lstat(file).await
                        && stat.is_file()
                        && (stat.dev, stat.ino) == spool.made
                    {
                        _ = unlink(file).await;
                    }
                    report
                })
            })
            .clone();
        finished.await
    }
}

impl Spool {
    async fn once(&self, ending: bool) -> HookTelemetryDrainReport {
        let mut reader = self.reader.take();
        let (file, made) = (self.target.file.clone(), self.made);
        let read = blocking(move || {
            let (report, valid) = reader.drain(&file, made, ending);
            Ok::<_, NodeError>((reader, report, valid))
        })
        .await;
        let Ok((reader, mut report, valid)) = read else {
            // The daemon is stopping: nothing was read, and nothing will be.
            return HookTelemetryDrainReport::default();
        };
        *self.reader.borrow_mut() = reader;
        if valid.is_empty() {
            return report;
        }
        let count = valid.len() as i64;
        let consumer = self.consumer.borrow().clone();
        let kept = match consumer {
            Some(consumer) => consumer(valid).await.is_ok(),
            None => false,
        };
        if kept {
            report.accepted += count;
        } else {
            report.dropped += count;
        }
        report
    }
}

/// How far a spool has been read.
#[derive(Default)]
struct Reader {
    offset: u64,
    pending: Vec<u8>,
    /// The rest of a line already rejected for its length is passed over.
    skipping: bool,
    lines: usize,
    refused: Option<String>,
}

impl Reader {
    fn drain(
        &mut self,
        file: &str,
        made: (u64, u64),
        ending: bool,
    ) -> (HookTelemetryDrainReport, Vec<HookTelemetryLine>) {
        let mut report = HookTelemetryDrainReport::default();
        let mut valid = Vec::new();
        if self.refused.is_none() {
            self.refused = self.read(file, made, ending, &mut report, &mut valid).err();
        }
        report.refused.clone_from(&self.refused);
        (report, valid)
    }

    /// Read what was appended since the last drain, or say why the spool is not read again.
    fn read(
        &mut self,
        file: &str,
        made: (u64, u64),
        ending: bool,
        report: &mut HookTelemetryDrainReport,
        valid: &mut Vec<HookTelemetryLine>,
    ) -> std::result::Result<(), String> {
        let unreadable = |error: NodeError| format!("spool could not be read: {}", error.code);
        let flags = OpenFlags::RDONLY | OpenFlags::NOFOLLOW | OpenFlags::NONBLOCK;
        let spool = sync::open(file, flags).map_err(|error| format!("spool could not be opened: {}", error.code))?;
        let stat = spool.stat().map_err(unreadable)?;
        if !stat.is_file() || (stat.dev, stat.ino) != made {
            return Err("spool is not the file Orrery made".to_owned());
        }
        if let Some(why) = not_private(&stat).or((stat.nlink != 1).then_some("has another name")) {
            return Err(format!("spool {why}"));
        }
        // Anything past the limit is never read; the hook stops appending there.
        let end = stat.size.min(HOOK_TELEMETRY_SPOOL_LIMIT);
        let read = self.read_to(end, &spool, report, valid).map_err(unreadable);
        if ending && !self.pending.is_empty() && !self.skipping {
            report.rejected += 1;
            self.pending.clear();
        }
        read
    }

    fn read_to(
        &mut self,
        end: u64,
        spool: &sync::File,
        report: &mut HookTelemetryDrainReport,
        valid: &mut Vec<HookTelemetryLine>,
    ) -> std::result::Result<(), NodeError> {
        let mut buffer = vec![0; DRAIN_CHUNK as usize];
        while self.offset < end {
            let want = DRAIN_CHUNK.min(end - self.offset) as usize;
            let read = spool.read(&mut buffer[..want], Some(self.offset))?;
            if read == 0 {
                break;
            }
            self.offset += read as u64;
            self.take(&buffer[..read], report, valid);
        }
        Ok(())
    }

    fn take(&mut self, bytes: &[u8], report: &mut HookTelemetryDrainReport, valid: &mut Vec<HookTelemetryLine>) {
        let mut parts = bytes.split(|byte| *byte == b'\n');
        // `split` ends with what follows the last newline: the start of a line still to come.
        let rest = parts.next_back().unwrap_or_default();
        for part in parts {
            self.pending.extend_from_slice(part);
            let bytes = std::mem::take(&mut self.pending);
            if std::mem::take(&mut self.skipping) {
                continue;
            }
            let text = String::from_utf8_lossy(&bytes);
            if string::trim(&text).is_empty() {
                continue;
            }
            match parse_hook_telemetry_line(&text) {
                None => report.rejected += 1,
                Some(_) if self.lines >= HOOK_TELEMETRY_SESSION_LINES => report.dropped += 1,
                Some(line) => {
                    self.lines += 1;
                    valid.push(line);
                }
            }
        }
        self.pending.extend_from_slice(rest);
        // A line still unended past the line limit is not a line: reject it now and skip to its end,
        // without holding it.
        if self.pending.len() >= LINE_LIMIT {
            if !self.skipping {
                report.rejected += 1;
            }
            self.skipping = true;
            self.pending = Vec::new();
        }
    }
}

/// Crash cleanup: remove the spools a process left behind when it stopped without finishing
/// them. Call it where the spool directory is set up (the session factory, at start), before
/// any session opens.
///
/// A left-behind spool is discarded, never ingested: the run, session and step it belonged to
/// were known only to the process that made it, and nothing in the spool may say so (its lines
/// are untrusted). A spool is left behind when the process its name records has exited, or is
/// this process and no longer live here. Another live process's spools are not touched. Only
/// regular files of this user are removed; a link in their place is removed as a link, never
/// followed. Returns how many were removed. Never fails for one file it cannot remove. `alive`
/// says whether a process is running; it is there for tests.
pub async fn sweep_hook_telemetry_spools(
    dir: &str,
    protected_paths: &ProtectedPaths,
    alive: Option<&dyn Fn(i64) -> bool>,
) -> Result<usize> {
    refuse_unsupported()?;
    check_spool_dir(dir, protected_paths).await?;
    let mut removed = 0;
    for name in readdir(dir).await? {
        let Some(pid) = spool_maker(&name) else {
            continue;
        };
        let path = join(&[dir, &name]);
        if LIVE_SPOOLS.with_borrow(|live| live.contains(&path)) {
            continue;
        }
        let running = || alive.map_or_else(|| process::alive(pid), |alive| alive(pid));
        if pid != i64::from(process::pid()) && running() {
            continue;
        }
        // One that is gone already, or not removable, is for the next sweep.
        if let Ok(stat) = lstat(&path).await
            && (stat.is_symbolic_link() || (stat.is_file() && not_private(&stat).is_none()))
            && unlink(&path).await.is_ok()
        {
            removed += 1;
        }
    }
    Ok(removed)
}

/// The process a spool's name records.
fn spool_maker(name: &str) -> Option<i64> {
    let found = regexp!(r"^tool-calls-(\d+)-[0-9a-f-]{36}\.spool$").exec(name)?;
    // A number no process can have is one that is gone.
    Some(found.get(1)?.parse().unwrap_or(i64::MAX))
}

#[cfg(all(test, unix))]
mod tests;
