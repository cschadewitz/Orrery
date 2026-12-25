//! The places memory is scoped to, made concrete (ADR 0012).
//!
//! - A **project** is an Orrery workspace, named by its workspace identity.
//! - A **repo** is a repository, named by `repo_identity` of the remote the workspace's checkout
//!   fetches from (`origin`).
//! - A session is in one workspace and in at most one repo. A session whose workspace has no
//!   remote (no git, no `origin`, or a remote that is a path on this machine) is in no repo: repo
//!   entries never reach it, and nothing learned there can be placed narrower than its project.

use orrery_js::{regexp, string};
use orrery_model::MemoryPlace;
use serde::{Deserialize, Serialize};
use url::Url;

/// Where a session runs: its workspace identity and, when it has one, its repo identity.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MemorySessionPlace {
    pub workspace: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
}

/// The schemes a remote may use, and the port each uses when a URL names none.
fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "https" => Some(443),
        "http" => Some(80),
        "ssh" | "git+ssh" | "ssh+git" => Some(22),
        "git" => Some(9418),
        _ => None,
    }
}

struct DocumentedHost {
    host: &'static str,
    schemes: &'static [&'static str],
    segments: usize,
}

/// Hosts with a documented repository identity, under which different spellings of a remote are
/// one repository. On github.com a repository is `owner/name`: names are case-insensitive, and
/// HTTPS, SSH (URL or `git@github.com:owner/name`) and an optional `.git`
/// all reach the same one. Every other host gets no equivalence beyond URL syntax.
const DOCUMENTED_HOSTS: &[DocumentedHost] = &[DocumentedHost {
    host: "github.com",
    schemes: &["https", "ssh", "git+ssh", "ssh+git", "scp"],
    segments: 2,
}];

/// The identity of a repository from a git remote URL. Two remotes get one identity only where a
/// rule establishes they are one repository; otherwise they stay apart, and a remote whose
/// identity cannot be established gets none.
///
/// - On a host in `DOCUMENTED_HOSTS` (github.com), every spelling that host documents as the same
///   repository gives `host/owner/name` in lower case: `git@github.com:Owner/Repo.git`,
///   `https://user:token@github.com/owner/repo` and `ssh://git@github.com/owner/repo` are all
///   `github.com/owner/repo`.
/// - Anywhere else the transport and the path are kept as written:
///   `<scheme>://<host>[:port]<path>` for a URL, and `scp:<host>:<path>` for an SCP-style remote
///   with an absolute path (`/srv/app`) or a named home (`~alice/app`). Only what URL syntax
///   makes equal is merged: user name and password are dropped (a credential is never kept), the
///   host is lower case, a scheme's own default port is dropped. A `.git` suffix, a trailing `/`,
///   path case and the scheme all stay.
///
/// `None`, never an error, when the remote is ambiguous or malformed: a path, `file://`, a
/// Windows drive, an unknown scheme, a query or fragment, an empty, `.` or `..` segment, an
/// encoded separator, broken percent-encoding, or, off a documented host, a path relative to the
/// login's home (`git@host:team/app`, `host:~/app`, `ssh://host/~/app`): the login is dropped, so
/// such a path cannot tell one account's repository from another's. Such a session is in no repo.
/// An SSH host alias stays as written (`work:/srv/app` is `scp:work:/srv/app`); git resolves it,
/// Orrery does not.
pub fn repo_identity(remote: Option<&str>) -> Option<String> {
    let text = string::trim(remote?);
    // A URL parser resolves `.`/`..` segments (also percent-encoded) before the path is seen here.
    if text.is_empty()
        || regexp!(r"(?:^|[/:])(?:\.|%2e){1,2}(?:[/?#]|$)", "i").test(text)
        || regexp!("%2f|%5c", "i").test(text)
    {
        return None;
    }
    let (scheme, host, path);
    if regexp!(r"^[a-z][a-z0-9+.-]*:\/\/", "i").test(text) {
        let url = Url::parse(text).ok()?;
        path = orrery_js::uri::decode_component(url.path())?;
        let default_port = default_port(url.scheme())?;
        if url.query().is_some_and(|query| !query.is_empty())
            || url.fragment().is_some_and(|fragment| !fragment.is_empty())
        {
            return None;
        }
        scheme = url.scheme().to_owned();
        let name = url.host_str().unwrap_or("");
        host = match url.port() {
            Some(port) if port != default_port => format!("{name}:{port}"),
            _ => name.to_owned(),
        };
    } else {
        let found = regexp!(r"^(?:[^@/]+@)?([^:/]+):(.+)$", "").exec(text)?;
        let name = found.get(1)?;
        // One letter before the colon is a Windows drive (`C:\repo`, `C:/repo`), not a host.
        if string::len(name) < 2 {
            return None;
        }
        scheme = "scp".to_owned();
        host = name.to_owned();
        path = found.get(2)?.to_owned();
    }
    let host = host.to_lowercase();
    if host.is_empty() || host.starts_with(':') {
        return None;
    }
    let inner = path.strip_prefix('/').unwrap_or(&path);
    let inner = inner.strip_suffix('/').unwrap_or(inner);
    let mut segments: Vec<&str> = inner.split('/').collect();
    if segments.iter().any(|segment| {
        matches!(*segment, "" | "." | "..") || segment.contains(|c: char| c == '\\' || string::is_space(c))
    }) {
        return None;
    }
    let scp = scheme == "scp";
    let documented = DOCUMENTED_HOSTS.iter().find(|known| known.host == host);
    if let Some(documented) = documented.filter(|known| known.schemes.contains(&scheme.as_str()))
        && !(scp && path.starts_with('/'))
    {
        let count = segments.len();
        let last = segments.last_mut()?;
        let bare = regexp!(r"\.git$", "i").replace(last, "");
        *last = &bare;
        if count != documented.segments || last.is_empty() {
            return None;
        }
        return Some(format!("{host}/{}", segments.join("/")).to_lowercase());
    }
    // Off a documented host, a path relative to the login's home (SCP without a leading `/`, or a
    // bare `~`) names a different repository for each account, and the login is not kept.
    if (scp && !path.starts_with('/') && !regexp!("^~[^/]", "").test(&path)) || segments.first() == Some(&"~") {
        return None;
    }
    Some(if scp {
        format!("scp:{host}:{path}")
    } else {
        format!("{scheme}://{host}{path}")
    })
}

/// A session's place from its workspace identity and the remote its checkout fetches from.
pub fn memory_session_place(workspace: &str, remote: Option<&str>) -> MemorySessionPlace {
    MemorySessionPlace {
        workspace: workspace.to_owned(),
        repo: repo_identity(remote),
    }
}

/// Whether an entry's place contains the session.
pub fn place_contains(place: &MemoryPlace, session: &MemorySessionPlace) -> bool {
    match place {
        MemoryPlace::Everywhere(_) => true,
        MemoryPlace::Project(project) => project.workspace == session.workspace,
        MemoryPlace::Repo(repo) => session.repo.as_ref() == Some(&repo.repo),
    }
}
