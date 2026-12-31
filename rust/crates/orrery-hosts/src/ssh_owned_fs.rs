//! Orrery's own `fs/*` I/O on an SSH host over SFTP (#1032), when no identity-bound path is
//! available there: the host has no `python3` for the helper (`ssh_owned_helper`), or its `python3`
//! lacks `dir_fd` or `O_NOFOLLOW`.
//!
//! SFTP (v3, and OpenSSH's extensions) reports no device or inode, so nothing here binds I/O to a
//! file's identity. What it does instead, all on the remote host:
//!
//! - The target and every session root are resolved physically, links followed, with `REALPATH`,
//!   `LSTAT` and `READLINK` ([`sftp_physical_path`], the same algorithm as the local
//!   `physical_path`). A path that leaves every root once resolved is refused, and the policy
//!   decides both the path as written and the file it reaches (`acp_session`).
//! - Only an ordinary file is read or written: `LSTAT` before the open, and `FSTAT` on the open
//!   handle, must show a regular file. A new file is opened `CREAT|EXCL`, which follows no link and
//!   fails when anything is already at the name.
//! - Before each effect the path is resolved again and must still reach the same file, and each
//!   directory made for a new file is checked (`LSTAT`: a directory, not a link) before the next is
//!   made in it.
//!
//! This containment is best effort, not proof. What is not covered, and is the stated residual on
//! these hosts only: the open handle is not bound to the checked file or to the root, so a file
//! swapped for another ordinary file (or a directory moved out of the roots) between a check and the
//! effect is not caught. A host with no SFTP subsystem is weaker still: its paths are compared as
//! written. Both are recorded `unbound`, and nothing that needs containment proved may count them as
//! proof (`owned_fs_io_proves_target` in `orrery-core`). A request that may have changed the host
//! and got no answer (the connection dropped) is effect-unknown, never no effect: only the server's
//! own refusal shows nothing was made. As on local hosts, a write that failed once it may have
//! changed something is effect-unknown, and a dropped session during an effect is never retried.

use bytes::Bytes;
use orrery_base::node_path::posix;
use orrery_base::{OrreryError, Result};
use orrery_contracts::agents::{
    OwnedFsFailedWithoutEffect, OwnedFsNotDispatched, OwnedFsTarget, mark_host_file_missing,
};
use orrery_js::string;
use orrery_sys::fs::sync::to_text;

use crate::sftp::{
    SFTP_MAX_LINK_HOPS, SSH_FX_FAILURE, SSH_FXF_CREAT, SSH_FXF_EXCL, SSH_FXF_READ, SSH_FXF_WRITE, SftpAttrs,
    SftpClient, SftpError, read_opened, write_all,
};

type Answer<T> = std::result::Result<T, SftpError>;

/// `path` as the remote file system resolves it: the part that does not exist yet is appended to the
/// deepest ancestor that does, and a link whose target does not exist yet is followed too. `None`
/// when it cannot be resolved for any reason but absence.
pub async fn sftp_physical_path(c: &SftpClient, path: &str) -> Answer<Option<String>> {
    match physical(c, posix::normalize(path)).await {
        Ok(path) => Ok(Some(path)),
        Err(error) if error.is_connection() => Err(error),
        Err(_) => Ok(None),
    }
}

/// Any status it fails with means the path is unresolvable.
async fn physical(c: &SftpClient, path: String) -> Answer<String> {
    let unresolvable = |why: &str| SftpError::status(SSH_FX_FAILURE, why);
    let mut head = path;
    // The names below `head`, deepest first.
    let mut rest: Vec<String> = Vec::new();
    let below = |head: &str, rest: &[String]| {
        let parts: Vec<&str> = std::iter::once(head)
            .chain(rest.iter().rev().map(String::as_str))
            .collect();
        posix::join(&parts)
    };
    let mut hops = 0;
    loop {
        match c.realpath(&head).await {
            Ok(real) => return Ok(below(&real, &rest)),
            Err(error) if error.is_missing() => {}
            Err(error) => return Err(error),
        }
        match unless_missing(c.lstat(&head).await)? {
            Some(attrs) if attrs.is_symlink() => {
                if hops >= SFTP_MAX_LINK_HOPS {
                    return Err(unresolvable("too many links"));
                }
                let link = c.readlink(&head).await?;
                // Joined as text, like the caller's path: the target's own `..` is resolved
                // physically.
                let mut target = if posix::is_absolute(&link) {
                    link
                } else {
                    format!("{}/{link}", posix::dirname(&head))
                };
                for name in rest.drain(..).rev() {
                    target.push('/');
                    target.push_str(&name);
                }
                head = target;
                hops += 1;
            }
            // There, yet REALPATH says it is not.
            Some(_) => return Err(unresolvable("no real path")),
            None => {
                let parent = posix::dirname(&head);
                if parent == head {
                    return Ok(below(&head, &rest));
                }
                let parent = parent.to_owned();
                rest.push(posix::basename(&head).to_owned());
                head = parent;
            }
        }
    }
}

fn unless_missing<T>(answer: Answer<T>) -> Answer<Option<T>> {
    match answer {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.is_missing() => Ok(None),
        Err(error) => Err(error),
    }
}

/// `resolve_owned_fs_target` on the remote host.
pub async fn sftp_owned_target(c: &SftpClient, path: &str, roots: &[String]) -> Answer<OwnedFsTarget> {
    let Some(io) = sftp_physical_path(c, path).await? else {
        return Ok(OwnedFsTarget::Unresolvable);
    };
    for root in roots {
        let Some(physical_root) = sftp_physical_path(c, root).await? else {
            return Ok(OwnedFsTarget::Unresolvable);
        };
        let rel = posix::relative(&physical_root, &io);
        if rel.is_empty() || (!rel.starts_with("..") && !posix::is_absolute(&rel)) {
            let as_written = posix::join(&[root, &rel]);
            return Ok(OwnedFsTarget::Inside { io, as_written });
        }
    }
    Ok(OwnedFsTarget::Outside)
}

fn not_dispatched(reason: &str) -> OrreryError {
    OwnedFsNotDispatched(reason.to_owned()).into()
}

fn without_effect(error: impl Into<OrreryError>) -> OrreryError {
    OwnedFsFailedWithoutEffect { original: error.into() }.into()
}

/// Read the resolved file `io`: an ordinary file before the open and on the handle.
pub async fn sftp_owned_read(c: &SftpClient, io: &str, max_bytes: Option<u64>) -> Result<String> {
    let before = match c.lstat(io).await {
        Err(error) if error.is_missing() => return Err(mark_host_file_missing(error.into())),
        before => before?,
    };
    if !before.is_regular_file() {
        return Err(not_dispatched(
            "not an ordinary file, or the file changed before it was read",
        ));
    }
    let changed = || not_dispatched("the file changed before it was read");
    let handle = unless_missing(c.open(io, SSH_FXF_READ).await)?.ok_or_else(changed)?;
    let content = async {
        let attrs = c.fstat(&handle).await?;
        if !attrs.is_regular_file() {
            return Err(changed());
        }
        Ok(read_opened(c, &handle, attrs, max_bytes, None).await?)
    }
    .await;
    c.close_later(&handle);
    content.map(to_text)
}

/// Write the resolved file `io`. An existing one must be an ordinary file before the open and on the
/// handle, and is truncated only then. A new one is created exclusively, after each missing
/// directory between its nearest existing ancestor and it is made and checked in turn.
pub async fn sftp_owned_write(c: &SftpClient, io: &str, content: &str) -> Result<()> {
    let content = string::to_utf8(content);
    let data = content.as_bytes();
    let Some(existing) = unless_missing(c.lstat(io).await).map_err(without_effect)? else {
        return create_new(c, io, data).await;
    };
    if !existing.is_regular_file() {
        return Err(not_dispatched(
            "not an ordinary file, or the file changed before it was written",
        ));
    }
    let changed = || not_dispatched("the file changed before it was written");
    let handle = unless_missing(c.open(io, SSH_FXF_WRITE).await)
        .map_err(without_effect)?
        .ok_or_else(changed)?;
    let refusal = match c.fstat(&handle).await {
        Ok(attrs) if attrs.is_regular_file() => None,
        Ok(_) => Some(changed()),
        Err(error) => Some(without_effect(error)),
    };
    if let Some(refusal) = refusal {
        c.close_later(&handle);
        return Err(refusal);
    }
    // From here on the file may change: no failure is "no effect". SFTP v3 has no truncate on a
    // handle, so the content is written from the start and the end trimmed with FSETSTAT size.
    Ok(finish_write(c, &handle, data, true).await?)
}

/// Whether the directory something goes in is still a directory reached by its own physical path.
async fn still_there(c: &SftpClient, dir: &str) -> Answer<bool> {
    let here = c.lstat(dir).await.is_ok_and(SftpAttrs::is_directory);
    Ok(here && sftp_physical_path(c, dir).await?.as_deref() == Some(dir))
}

async fn create_new(c: &SftpClient, io: &str, data: &[u8]) -> Result<()> {
    const DIRECTORY_CHANGED: &str = "the directory changed before the file was created";
    // The nearest existing ancestor, which must be a directory, and the names to make below it,
    // deepest first.
    let mut names: Vec<&str> = Vec::new();
    let mut anchor = posix::dirname(io);
    loop {
        if let Some(attrs) = unless_missing(c.lstat(anchor).await).map_err(without_effect)? {
            if !attrs.is_directory() {
                return Err(not_dispatched(DIRECTORY_CHANGED));
            }
            break;
        }
        let parent = posix::dirname(anchor);
        if parent == anchor {
            return Err(not_dispatched(DIRECTORY_CHANGED));
        }
        names.push(posix::basename(anchor));
        anchor = parent;
    }
    let mut made = false;
    let refuse = |made: bool, reason: &str| {
        if made {
            OrreryError::plain(format!("{reason}, after a directory was made for it"))
        } else {
            not_dispatched(reason)
        }
    };
    let mut dir = anchor.to_owned();
    for name in names.into_iter().rev() {
        let next = posix::join(&[&dir, name]);
        if !still_there(c, &dir).await? {
            return Err(refuse(made, DIRECTORY_CHANGED));
        }
        if let Err(error) = c.mkdir(&next).await {
            // Only the server's own answer says the directory was not made: a reply lost to the
            // connection may follow a directory that was made, so the effect is unknown.
            if made || error.is_connection() {
                return Err(error.into());
            }
            if c.lstat(&next).await.is_ok() {
                return Err(refuse(made, "a directory appeared before the file was created"));
            }
            return Err(without_effect(error));
        }
        made = true;
        dir = next;
    }
    if !still_there(c, &dir).await? {
        return Err(refuse(made, DIRECTORY_CHANGED));
    }
    let handle = match c.open(io, SSH_FXF_WRITE | SSH_FXF_CREAT | SSH_FXF_EXCL).await {
        Ok(handle) => handle,
        // An exclusive create the server refused made nothing; one whose reply was lost may have
        // made the file, so its effect is unknown.
        Err(error) if error.is_connection() => return Err(error.into()),
        Err(error) => {
            if c.lstat(io).await.is_ok() {
                return Err(refuse(made, "a file appeared before it was created"));
            }
            return Err(if made { error.into() } else { without_effect(error) });
        }
    };
    Ok(finish_write(c, &handle, data, false).await?)
}

/// Write all of `data` from the start, trim the rest when asked, and close: a failed close fails the
/// write.
async fn finish_write(c: &SftpClient, handle: &Bytes, data: &[u8], trim: bool) -> Answer<()> {
    let written = async {
        write_all(c, handle, data).await?;
        if trim {
            c.truncate_handle(handle, data.len() as u64).await?;
        }
        Ok(())
    }
    .await;
    if written.is_err() {
        c.close_later(handle);
        return written;
    }
    // Awaited: a server may only report a failed flush (a full disk) on close.
    c.close(handle).await
}
