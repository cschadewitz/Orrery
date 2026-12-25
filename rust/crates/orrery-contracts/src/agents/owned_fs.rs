//! What Orrery's own file executor names (#703). The checks that make and use these are
//! `orrery-guards`' (`owned_fs_gate`, `owned_fs_io`); hosts and sessions share the types.

use std::fmt;

use orrery_base::OrreryError;

/// Whether an `fs/*` operation reads or writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FsAccess {
    Read,
    Write,
}

impl FsAccess {
    pub fn as_str(self) -> &'static str {
        match self {
            FsAccess::Read => "read",
            FsAccess::Write => "write",
        }
    }
}

/// What an `fs/*` operation is bound to: the file, or the directory it will be created under.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnedFsBinding {
    /// The resolved file the I/O goes to.
    pub io: String,
    /// Whether the file existed when it was authorized.
    pub exists: bool,
    /// `io` when it existed, else its nearest existing ancestor directory.
    pub anchor: String,
    /// `dev:ino` of `anchor`.
    pub identity: String,
}

/// Where an `fs/*` request really lands (#703).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwnedFsTarget {
    /// `{ ok: true }`. `io` is the file the request reaches, links followed, and is what the I/O
    /// is done on. `as_written` is that same file named under the session root it is in, as that
    /// root is written, so the policy reads it like any other path in the workspace (a workspace
    /// reached through a linked directory, such as macOS's `/tmp`, still matches its own rules).
    Inside { io: String, as_written: String },
    /// `{ ok: false, reason: "outside" }`: not inside any session root once resolved, which is a
    /// link leading out of them.
    Outside,
    /// `{ ok: false, reason: "unresolvable" }`: the path or a root cannot be resolved for any
    /// reason but absence. It cannot be shown to be inside the roots, so it is refused too.
    Unresolvable,
}

/// Refused before any byte was read or written.
#[derive(Clone, Debug)]
pub struct OwnedFsNotDispatched(pub String);

/// A bounded read of a file larger than the bound: nothing of it is returned.
#[derive(Clone, Debug)]
pub struct OwnedFsTooLarge(pub String);

/// A write that failed before anything was changed: positive evidence of no effect (#703 review).
/// Any other write failure leaves the effect unknown.
#[derive(Clone, Debug)]
pub struct OwnedFsFailedWithoutEffect {
    pub original: OrreryError,
}

impl fmt::Display for OwnedFsNotDispatched {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl fmt::Display for OwnedFsTooLarge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl fmt::Display for OwnedFsFailedWithoutEffect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.original.message())
    }
}

macro_rules! error_class {
    ($($name:ident)*) => {$(
        impl std::error::Error for $name {}
        impl From<$name> for OrreryError {
            fn from(error: $name) -> Self {
                OrreryError::foreign(error)
            }
        }
    )*};
}
error_class!(OwnedFsNotDispatched OwnedFsTooLarge OwnedFsFailedWithoutEffect);
