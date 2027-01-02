//! The fence that keeps every writer out of a workspace while the app updates it, from
//! packages/protocol/src/update-window.ts.
//!
//! The app owns the window: it closes it, migrates and opens it again. This is the daemon's side.
//! It finds the enrolled roots around its configuration and its store, holds one of each root's
//! slots for as long as it runs, and reads whether the window still admits new work.

use std::collections::HashSet;
use std::future::poll_fn;
use std::net::Ipv4Addr;
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::Duration;

use orrery_base::{Json, OrreryError, Result, node_path as path, spawn};
use orrery_js::json;
use orrery_js::string::{compare, locale_compare};
use orrery_protocol::first_run_fence::{
    FenceDirectory, assert_fence_volume, fence_boot, fence_directory, fence_hash, fence_port, holds_first_run_ownership,
};
use orrery_protocol::generated::update_window::{
    Anchor, Enrollment, UpdateWindowState, UpdateWindowStatePhase as Phase,
};
use orrery_schema::Parse;
use orrery_sys::error::NodeError;
use orrery_sys::fs::{OpenFlags, sync};
use orrery_sys::process;
use serde::Serialize;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, sleep_until};

const GUARD: &str = ".orca-update-window.json"; // rename-keep: written by the release being updated from
const SLOTS: u16 = 8;
const RECORD_BYTES: usize = 16384;
const ACCEPT_PAUSE: Duration = Duration::from_millis(100);
/// How long enrolling a root waits, in all, for ports that are in use. A slot is an ordinary port, so any
/// program's connection can have one for a moment (#2782). Longer than that, it may be a writer: refuse.
const BUSY_PORT_WAIT: Duration = Duration::from_secs(2);
const BUSY_PORT_RETRY: Duration = Duration::from_millis(50);

fn unavailable() -> OrreryError {
    OrreryError::plain("Protected update window unavailable")
}

fn read(path: &str) -> Result<Json> {
    let file = sync::open(path, OpenFlags::RDONLY | OpenFlags::NOFOLLOW | OpenFlags::NONBLOCK)?;
    let before = file.stat()?;
    if !before.is_file()
        || before.nlink != 1
        || process::getuid() != Some(before.uid)
        || before.mode & 0o077 != 0
        || before.size > RECORD_BYTES as u64
    {
        return Err(unavailable());
    }
    let bytes = file.read_file()?;
    let after = file.stat()?;
    let entry = sync::lstat(path)?;
    if bytes.len() as u64 != before.size
        || after.size != before.size
        || after.mtime_ms() != before.mtime_ms()
        || (entry.dev, entry.ino) != (before.dev, before.ino)
    {
        return Err(unavailable());
    }
    json::parse(&sync::to_text(bytes)).map_err(OrreryError::foreign)
}

fn read_as<T: Parse>(path: &str) -> Result<T> {
    T::parse(&read(path)?).map_err(|_| unavailable())
}

/// Whether the record at `path` is exactly `expected`, its keys in the same order.
fn holds(path: &str, expected: &impl Serialize) -> Result<bool> {
    Ok(json::stringify(&read(path)?) == json::stringify(expected))
}

fn sync_directory(path: &str) -> Result<()> {
    let directory = sync::open(path, OpenFlags::RDONLY | OpenFlags::DIRECTORY | OpenFlags::NOFOLLOW)?;
    directory.sync()?;
    Ok(directory.close()?)
}

/// Replace a record. A temporary file left by a lost acknowledgement stays: it is never retried,
/// and every reader refuses the window it belongs to.
fn write(path: &str, value: &impl Serialize) -> Result<()> {
    let text = json::stringify(value) + "\n";
    if text.len() > RECORD_BYTES {
        return Err(unavailable());
    }
    let temporary = format!("{path}.tmp");
    let flags = OpenFlags::WRONLY | OpenFlags::CREAT | OpenFlags::EXCL | OpenFlags::NOFOLLOW;
    let file = sync::open_mode(&temporary, flags, 0o600)?;
    file.write_all(text.as_bytes())?;
    file.sync()?;
    file.close()?;
    let directory = path::dirname(path);
    sync_directory(directory)?;
    sync::rename(&temporary, path)?;
    sync_directory(directory)
}

fn missing(error: &NodeError) -> bool {
    error.is("ENOENT")
}

fn exists(path: &str) -> Result<bool> {
    match sync::lstat(path) {
        Ok(_) => Ok(true),
        Err(error) if missing(&error) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Remove one of this namespace's own unpublished or abandoned records.
fn discard(path: &str) -> Result<()> {
    match sync::unlink(path) {
        Ok(()) => sync_directory(path::dirname(path)),
        Err(error) if missing(&error) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn guard(root: &str) -> String {
    path::join(&[root, GUARD])
}

fn inside(path: &str, root: &str) -> bool {
    path.strip_prefix(root).is_some_and(|rest| rest.starts_with('/'))
}

/// Roots may not hold, or sit inside, the control namespace or one another.
fn overlaps(control: &str, roots: &[FenceDirectory]) -> bool {
    roots.iter().any(|root| {
        root.path == control
            || inside(&root.path, control)
            || inside(control, &root.path)
            || roots.iter().any(|other| inside(&root.path, &other.path))
    })
}

fn state(control: &str) -> Result<UpdateWindowState> {
    if exists(&path::join(&[control, "window.json.tmp"]))? {
        return Err(unavailable());
    }
    let state: UpdateWindowState = read_as(&path::join(&[control, "window.json"]))?;
    let enrollment = Enrollment {
        id: state.id.clone(),
        roots: state.roots.clone(),
        control: fence_directory(control)?,
    };
    if !holds(&path::join(&[control, "enrolled.json"]), &enrollment)? {
        return Err(unavailable());
    }
    Ok(state)
}

fn anchor(root: &str) -> Result<(Anchor, UpdateWindowState)> {
    let anchor: Anchor = read_as(&guard(root))?;
    if anchor.root != fence_directory(root)? || anchor.control != fence_directory(&anchor.control.path)? {
        return Err(unavailable());
    }
    let state = state(&anchor.control.path)?;
    if state.id != anchor.id || !state.roots.contains(&anchor.root) {
        return Err(unavailable());
    }
    Ok((anchor, state))
}

/// Validate every retained enrollment against its live directory and immutable anchor.
pub fn inspect_update_window_roots(control: &str) -> Result<UpdateWindowState> {
    let current = state(control)?;
    check_anchors(&current, &fence_directory(control)?)?;
    Ok(current)
}

fn check_anchors(current: &UpdateWindowState, control: &FenceDirectory) -> Result<()> {
    for root in &current.roots {
        if anchor(&root.path)?.0 != anchor_of(&current.id, root, control) {
            return Err(unavailable());
        }
    }
    Ok(())
}

fn anchor_of(id: &str, root: &FenceDirectory, control: &FenceDirectory) -> Anchor {
    Anchor {
        id: id.to_owned(),
        root: root.clone(),
        control: control.clone(),
    }
}

/// New admissions require the durable window to remain open.
pub fn update_admission_open(root: &str) -> bool {
    anchor(root).is_ok_and(|(_, state)| state.phase == Phase::Open)
}

/// A held lifetime writer may finish existing work until the final stop boundary.
/// This is not permission to acquire ownership or start a new run.
pub fn update_existing_work_allowed(root: &str) -> bool {
    anchor(root).is_ok_and(|(_, state)| matches!(state.phase, Phase::Open | Phase::Draining | Phase::Deferring))
}

/// The loopback port that is `slot` of `root`.
fn port(root: &FenceDirectory, slot: u16) -> Result<u16> {
    port_in(&fence_boot()?.kernel_domain, root, slot)
}

fn port_in(kernel_domain: &str, root: &FenceDirectory, slot: u16) -> Result<u16> {
    // Include kernel domain: an unsupported/shared volume is refused, never given an alternate lock.
    // rename-keep: names a window the release being updated from opened
    let identity = json::stringify(&("orca-update-window-v1", kernel_domain, root));
    let hash = u32::from_str_radix(&fence_hash(&identity)[..8], 16).map_err(OrreryError::foreign)?;
    let base = (hash % 5000) as u16;
    Ok(20000 + base * SLOTS + slot)
}

/// `root`'s slots, those that a first-run fence also needs last (#2698): the first-run port of an
/// enrolled root with first-run records can be one of them. An ordinary writer takes the first
/// free one. A replacement may take only the very first, so one launch admits one replacement
/// however many slots its window released.
fn slots_for(root: &FenceDirectory, roots: &[FenceDirectory]) -> Result<Vec<u16>> {
    let mut first_run = Vec::new();
    for each in roots {
        if holds_first_run_ownership(&each.path)? {
            first_run.push(fence_port(each));
        }
    }
    let mut slots = Vec::new();
    for slot in 0..SLOTS {
        slots.push((first_run.contains(&port(root, slot)?), slot));
    }
    slots.sort_unstable();
    Ok(slots.into_iter().map(|(_, slot)| slot).collect())
}

/// A held port. Dropping this gives it back at once.
struct Slot {
    _listener: Rc<TcpListener>,
    accepting: JoinHandle<()>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.accepting.abort();
    }
}

async fn listen(port: u16) -> Result<Slot> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .await
        .map_err(|error| NodeError::new(&error, "listen"))?;
    let listener = Rc::new(listener);
    // An aborted task ends only at the next turn, so the task does not own the listener.
    let held = Rc::downgrade(&listener);
    let accept = move |context: &mut Context<'_>| match held.upgrade() {
        Some(listener) => listener.poll_accept(context).map(|accepted| Some(accepted.is_ok())),
        None => Poll::Ready(None),
    };
    Ok(Slot {
        _listener: listener,
        // Whoever connects learns that somebody is here, and nothing else.
        accepting: spawn(async move {
            while let Some(accepted) = poll_fn(&accept).await {
                // Without a free descriptor the next try would fail at once, for as long as there is none.
                if !accepted {
                    sleep(ACCEPT_PAUSE).await;
                }
            }
        }),
    })
}

/// Listen on `port`, trying again while it is in use, up to `until`.
async fn listen_until(port: u16, until: Instant) -> Result<Slot> {
    loop {
        match listen(port).await {
            Err(error) if error.is_errno("EADDRINUSE") && Instant::now() < until => {
                sleep_until(until.min(Instant::now() + BUSY_PORT_RETRY)).await;
            }
            settled => return settled,
        }
    }
}

async fn hold(root: &FenceDirectory, slot: u16) -> Result<Slot> {
    listen(port(root, slot)?).await
}

/// What the app gave a replacement daemon that it starts while the window is closed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateLaunch {
    pub attempt: String,
    pub token: String,
}

/// One of a root's slots, held until this is dropped. The daemon keeps it until it exits.
pub struct UpdateWriterLease {
    root: String,
    anchor: Anchor,
    /// The attempt a replacement daemon belongs to.
    replacement: Option<String>,
    _slot: Slot,
}

impl UpdateWriterLease {
    pub fn check(&self) -> bool {
        anchor(&self.root).is_ok_and(|(anchor, state)| {
            anchor == self.anchor
                && (self.replacement.is_none()
                    || (state.attempt == self.replacement
                        && matches!(state.phase, Phase::Migrating | Phase::Validating)))
        })
    }
}

/// Acquire before bootstrap/migration/auth/store writes, then check DURABLE admission.
/// Existing holders may finish naturally during drain. The kernel retains their slot until
/// process exit or explicit clean writer shutdown, even if the app/supervisor crashes.
pub async fn enter_update_writer(root: &str, launch: Option<&UpdateLaunch>) -> Result<Option<UpdateWriterLease>> {
    if !exists(&guard(root))? {
        return Ok(None); // Unenrolled is never update-owner proof.
    }
    assert_fence_volume(root)?;
    let (initial, enrolled) = anchor(root)?;
    let mut held = None;
    let mut slots = slots_for(&initial.root, &enrolled.roots)?;
    if launch.is_some() {
        slots.truncate(1);
    }
    for slot in slots {
        match hold(&initial.root, slot).await {
            Ok(slot) => held = Some(slot),
            Err(error) if error.is_errno("EADDRINUSE") => continue,
            Err(error) => return Err(error),
        }
        break;
    }
    let slot = held.ok_or_else(unavailable)?;
    let (current, state) = anchor(root)?;
    let replacement = launch.filter(|launch| {
        state.attempt.as_ref() == Some(&launch.attempt)
            && state.launch_hash.as_ref() == Some(&fence_hash(&launch.token))
            && matches!(state.phase, Phase::Migrating | Phase::Validating)
    });
    if current != initial || (state.phase != Phase::Open && replacement.is_none()) {
        return Err(unavailable());
    }
    Ok(Some(UpdateWriterLease {
        root: root.to_owned(),
        anchor: initial,
        replacement: replacement.map(|launch| launch.attempt.clone()),
        _slot: slot,
    }))
}

/// The enrolled roots at or above `paths`: a store/config alias cannot bypass an enrolled parent.
pub fn configured_update_writer_roots(paths: &[&str]) -> Result<Vec<String>> {
    let mut roots = Vec::new();
    for input in paths {
        let mut at = path::resolve(&[input]);
        for _ in 0..256 {
            if exists(&guard(&at))? && !roots.contains(&at) {
                roots.push(at.clone());
            }
            let parent = path::dirname(&at);
            if parent == at {
                break;
            }
            at = parent.to_owned();
        }
    }
    roots.sort_by(|a, b| compare(a, b));
    Ok(roots)
}

/// The guard each of `roots` has, if any.
fn guards_of(roots: &[FenceDirectory]) -> Result<Vec<Option<Anchor>>> {
    let read = |root: &FenceDirectory| {
        let guard = guard(&root.path);
        exists(&guard)?.then(|| read_as(&guard)).transpose()
    };
    roots.iter().map(read).collect()
}

/// Extend an OPEN managed namespace before starting a producer for its new roots.
/// Existing root identities/anchors never change. Enrollment owns every new root slot
/// and a control mutex. A torn publication closes admission rather than repairing it;
/// only the owner's next startup re-anchors it (`reanchorUpdateWindow`).
/// This excludes participating producers, not arbitrary filesystem writers.
pub async fn enroll_update_window_roots(control: &str, requested: &[&str]) -> Result<UpdateWindowState> {
    let normal = |at: &str| path::is_absolute(at) && path::resolve(&[at]) == at;
    if !normal(control) || !(1..=32).contains(&requested.len()) {
        return Err(unavailable());
    }
    let identity = fence_directory(control)?;
    let until = Instant::now() + BUSY_PORT_WAIT;
    let mutex = port(&identity, 0)?;
    let _mutex = listen_until(mutex, until).await?;
    let current = state(control)?;
    if current.phase != Phase::Open || current.attempt.is_some() {
        return Err(unavailable());
    }
    check_anchors(&current, &identity)?;
    if !requested.iter().all(|path| normal(path)) {
        return Err(unavailable());
    }
    // A parent root covers its configured store descendants. Existing enrolled roots
    // cannot be replaced by a broader parent or transplanted to another namespace.
    let mut additions = Vec::<FenceDirectory>::new();
    for at in requested {
        if additions.iter().any(|root| root.path == *at)
            || current
                .roots
                .iter()
                .any(|root| root.path == *at || inside(at, &root.path))
            || requested.iter().any(|other| inside(at, other))
        {
            continue;
        }
        assert_fence_volume(at)?;
        additions.push(fence_directory(at)?);
    }
    let mut roots = [&current.roots[..], &additions].concat();
    roots.sort_by(|a, b| locale_compare(&a.path, &b.path));
    if roots.len() > 32 || overlaps(control, &roots) {
        return Err(unavailable());
    }
    if additions.is_empty() {
        return Ok(current);
    }
    // A guard this namespace left on a root it no longer enrolls (one moved away and
    // de-enrolled, or a copy) admits nobody: anchor() refuses it. It is replaced, after
    // also fencing the identity it recorded, unless that identity is still enrolled.
    let mut fenced = additions.clone();
    let guards = guards_of(&additions)?;
    for stale in guards.iter().flatten().cloned() {
        if stale.id != current.id && stale.control.path != control {
            return Err(unavailable());
        }
        if !current.roots.contains(&stale.root) {
            fenced.push(stale.root);
        }
    }
    // Every slot of every identity, each port once: two identities may hash to one slot range.
    let mut taken = HashSet::from([mutex]);
    let mut held = Vec::new();
    for root in &fenced {
        for slot in 0..SLOTS {
            let port = port(root, slot)?;
            if taken.insert(port) {
                held.push(listen_until(port, until).await?);
            }
        }
    }
    if state(control)? != current || fence_directory(control)? != identity {
        return Err(unavailable());
    }
    for root in &additions {
        if fence_directory(&root.path)? != *root {
            return Err(unavailable());
        }
    }
    // Another namespace may have enrolled a root, and released its slots, while this one waited for them.
    if guards_of(&additions)? != guards {
        return Err(unavailable());
    }
    let next = UpdateWindowState {
        roots: roots.clone(),
        ..current
    };
    // Until the final enrollment publication, ordinary readers refuse the mismatch.
    write(&path::join(&[control, "window.json"]), &next)?;
    for root in &additions {
        let guard = guard(&root.path);
        discard(&format!("{guard}.tmp"))?;
        write(&guard, &anchor_of(&next.id, root, &identity))?;
    }
    let enrollment = Enrollment {
        id: next.id,
        roots,
        control: identity,
    };
    write(&path::join(&[control, "enrolled.json"]), &enrollment)?;
    inspect_update_window_roots(control)
}

#[cfg(all(test, unix))]
pub(crate) mod tests;
