//! Generated from packages/protocol/src/server-courier.ts by rust/schema-export. Do not edit.

/// Must match `BUNDLE_REPOSITORY` in tools/deploy/orrery-release.py (a test reads it).
pub const BUNDLE_REPOSITORY: &str = "cschadewitz/Orrery";

/// Must match `COSIGN_VERSION` and `COSIGN_SHA256` in tools/deploy/orrery-release.py.
pub const COSIGN_VERSION: &str = "v3.1.4";

/// The type of [`WINDOWS_COSIGN_PIN`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowsCosignPin {
    pub name: &'static str,
    pub sha256: &'static str,
}

/// Must match `$CosignName` and `$CosignSha256` in tools/deploy/orrery-server-setup.ps1.
pub const WINDOWS_COSIGN_PIN: WindowsCosignPin = WindowsCosignPin {
    name: "cosign-windows-amd64.exe",
    sha256: "cbe953787074611f1334cbf37dc1cf953995bb8c45398eb4fc7bb781d29c1f2a",
};

/// Must match `PUSHED_TRUSTED_ROOT` in tools/deploy/orrery-release.py.
pub const TRUSTED_ROOT_FILE: &str = "trusted_root.json";

/// The Sigstore trusted roots this release carries, by sha256: the host trusts a carried root only
/// by this pin (`TRUSTED_ROOT_SHA256` in tools/deploy/orrery-release.py, which must match), so the
/// client refuses to carry any other. A release adds the digest of a new root Sigstore publishes.
pub const TRUSTED_ROOT_PINS: &[&str] = &["6494e21ea73fa7ee769f85f57d5a3e6a08725eae1e38c755fc3517c9e6bc0b66"];

/// Sigstore's public-good TUF repository, which cosign itself reads.
pub const SIGSTORE_TUF: &str = "https://tuf-repo-cdn.sigstore.dev";

/// The parent of every directory the courier makes on a host, relative to the account's home
/// (ssh runs remote commands there). Each push makes a new child with a name only this computer
/// chose, so the courier only ever writes into, and removes, a directory it created.
pub const COURIER_PARENT: &str = ".cache/orrery-courier";

/// The same parent on a Windows server, relative to the account's `%LOCALAPPDATA%`.
pub const WINDOWS_COURIER_PARENT: &str = "orrery-courier";

/// A large archive over a slow tailnet path: minutes, not seconds.
pub const PUSH_TIMEOUT_MS: i64 = 1_800_000;
