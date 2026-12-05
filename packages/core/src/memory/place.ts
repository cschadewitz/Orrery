/**
 * The places memory is scoped to, made concrete (ADR 0012).
 *
 * - A **project** is an Orrery workspace, named by its workspace identity.
 * - A **repo** is a repository, named by `repoIdentity` of the remote the workspace's checkout
 *   fetches from (`origin`).
 * - A session is in one workspace and in at most one repo. A session whose workspace has no
 *   remote (no git, no `origin`, or a remote that is a path on this machine) is in no repo: repo
 *   entries never reach it, and nothing learned there can be placed narrower than its project.
 */
import type { MemoryPlace } from "../model/memory.js";

/** Where a session runs: its workspace identity and, when it has one, its repo identity. */
export interface MemorySessionPlace {
  readonly workspace: string;
  readonly repo?: string;
}

const SCP_LIKE = /^(?:[^@/]+@)?([^:/]+):(.+)$/;

/** The schemes a remote may use, and the port each uses when a URL names none. */
const DEFAULT_PORTS: Readonly<Record<string, string>> = {
  "https:": "443",
  "http:": "80",
  "ssh:": "22",
  "git+ssh:": "22",
  "ssh+git:": "22",
  "git:": "9418",
};

/**
 * Hosts with a documented repository identity, under which different spellings of a remote are
 * one repository. On github.com a repository is `owner/name`: names are case-insensitive, and
 * HTTPS, SSH (URL or `git@github.com:owner/name`) and an optional `.git`
 * all reach the same one. Every other host gets no equivalence beyond URL syntax.
 */
const DOCUMENTED_HOSTS: ReadonlyMap<string, { schemes: readonly string[]; segments: number }> = new Map([
  ["github.com", { schemes: ["https:", "ssh:", "git+ssh:", "ssh+git:", "scp:"], segments: 2 }],
]);

/**
 * The identity of a repository from a git remote URL. Two remotes get one identity only where a
 * rule establishes they are one repository; otherwise they stay apart, and a remote whose
 * identity cannot be established gets none.
 *
 * - On a host in `DOCUMENTED_HOSTS` (github.com), every spelling that host documents as the same
 *   repository gives `host/owner/name` in lower case: `git@github.com:Owner/Repo.git`,
 *   `https://user:token@github.com/owner/repo` and `ssh://git@github.com/owner/repo` are all
 *   `github.com/owner/repo`.
 * - Anywhere else the transport and the path are kept as written:
 *   `<scheme>://<host>[:port]<path>` for a URL, and `scp:<host>:<path>` for an SCP-style remote
 *   with an absolute path (`/srv/app`) or a named home (`~alice/app`). Only what URL syntax
 *   makes equal is merged: user name and password are dropped (a credential is never kept), the
 *   host is lower case, a scheme's own default port is dropped. A `.git` suffix, a trailing `/`,
 *   path case and the scheme all stay.
 *
 * `undefined`, never a throw, when the remote is ambiguous or malformed: a path, `file://`, a
 * Windows drive, an unknown scheme, a query or fragment, an empty, `.` or `..` segment, an
 * encoded separator, broken percent-encoding, or, off a documented host, a path relative to the
 * login's home (`git@host:team/app`, `host:~/app`, `ssh://host/~/app`): the login is dropped, so
 * such a path cannot tell one account's repository from another's. Such a session is in no repo.
 * An SSH host alias stays as written (`work:/srv/app` is `scp:work:/srv/app`); git resolves it,
 * Orrery does not.
 */
export function repoIdentity(remote: string | undefined): string | undefined {
  const text = remote?.trim();
  // A URL parser resolves `.`/`..` segments (also percent-encoded) before the path is seen here.
  if (!text || /(?:^|[/:])(?:\.|%2e){1,2}(?:[/?#]|$)/i.test(text) || /%2f|%5c/i.test(text)) return undefined;
  let scheme: string;
  let host: string;
  let path: string;
  if (/^[a-z][a-z0-9+.-]*:\/\//i.test(text)) {
    let url: URL;
    try {
      url = new URL(text);
      path = decodeURIComponent(url.pathname);
    } catch {
      return undefined;
    }
    const defaultPort = DEFAULT_PORTS[url.protocol];
    if (defaultPort === undefined || url.search || url.hash) return undefined;
    scheme = url.protocol;
    host = url.port && url.port !== defaultPort ? `${url.hostname}:${url.port}` : url.hostname;
  } else {
    const match = SCP_LIKE.exec(text);
    // One letter before the colon is a Windows drive (`C:\repo`, `C:/repo`), not a host.
    if (!match || match[1]!.length < 2) return undefined;
    scheme = "scp:";
    host = match[1]!;
    path = match[2]!;
  }
  host = host.toLowerCase();
  if (!host || host.startsWith(":")) return undefined;
  const segments = path.replace(/^\//, "").replace(/\/$/, "").split("/");
  if (segments.some((segment) => segment === "" || segment === "." || segment === ".." || /[\\\s]/.test(segment)))
    return undefined;

  const documented = DOCUMENTED_HOSTS.get(host);
  if (documented?.schemes.includes(scheme) && !(scheme === "scp:" && path.startsWith("/"))) {
    const last = segments.length - 1;
    segments[last] = segments[last]!.replace(/\.git$/i, "");
    if (segments.length !== documented.segments || segments[last] === "") return undefined;
    return `${host}/${segments.join("/")}`.toLowerCase();
  }
  // Off a documented host, a path relative to the login's home (SCP without a leading `/`, or a
  // bare `~`) names a different repository for each account, and the login is not kept.
  if ((scheme === "scp:" && !path.startsWith("/") && !/^~[^/]/.test(path)) || segments[0] === "~") return undefined;
  return scheme === "scp:" ? `scp:${host}:${path}` : `${scheme}//${host}${path}`;
}

/** A session's place from its workspace identity and the remote its checkout fetches from. */
export function memorySessionPlace(workspace: string, remote?: string): MemorySessionPlace {
  const repo = repoIdentity(remote);
  return repo === undefined ? { workspace } : { workspace, repo };
}

/** Whether an entry's place contains the session. */
export function placeContains(place: MemoryPlace, session: MemorySessionPlace): boolean {
  switch (place.kind) {
    case "everywhere":
      return true;
    case "project":
      return place.workspace === session.workspace;
    case "repo":
      return session.repo !== undefined && place.repo === session.repo;
  }
}
