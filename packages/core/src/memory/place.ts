/**
 * The places memory is scoped to, made concrete (ADR 0012).
 *
 * - A **project** is an ORCA workspace, named by its workspace identity.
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

/** The port each scheme uses when a URL names none. */
const DEFAULT_PORTS: Readonly<Record<string, string>> = {
  "https:": "443",
  "http:": "80",
  "ssh:": "22",
  "git+ssh:": "22",
  "ssh+git:": "22",
  "git:": "9418",
};

/**
 * Hosts whose own rules make owner and repository names case-insensitive, so the path is lower
 * cased there and nowhere else. Every other server is taken to be case-sensitive.
 */
const CASE_INSENSITIVE_PATH_HOSTS: ReadonlySet<string> = new Set(["github.com"]);

/**
 * The identity of a repository from a git remote URL: `host[:port]/path`. Distinct remotes stay
 * distinct unless a rule below makes them the same repository:
 * - user name and password are dropped (a credential is never kept);
 * - the scheme is dropped, and so is a port that is the scheme's default; any other port stays
 *   (`git.example.com:8443/team/app` is not `git.example.com/team/app`);
 * - the host is lower case (DNS names are); the path keeps its case except on a host listed in
 *   `CASE_INSENSITIVE_PATH_HOSTS`;
 * - one trailing `/` and one trailing `.git` are dropped (git servers serve a repository by both).
 * So `git@github.com:Owner/Repo.git`, `https://user:token@github.com/owner/repo` and
 * `ssh://git@github.com:22/owner/repo/` are all `github.com/owner/repo`.
 *
 * `undefined`, never a throw, when the remote is ambiguous or malformed: a path, `file://`, a
 * Windows drive, an unknown scheme, an empty path segment, a `.` or `..` segment, or broken
 * percent-encoding. Such a session is in no repo. An SSH host alias stays as written
 * (`work:owner/repo` is `work/owner/repo`); git resolves it, ORCA does not.
 */
export function repoIdentity(remote: string | undefined): string | undefined {
  const text = remote?.trim();
  // A URL parser resolves `.`/`..` segments (also percent-encoded) before the path is seen here.
  if (!text || /(?:^|[/:])(?:\.|%2e){1,2}(?:[/?#]|$)/i.test(text) || /%2f|%5c/i.test(text)) return undefined;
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
    host = url.port && url.port !== defaultPort ? `${url.hostname}:${url.port}` : url.hostname;
  } else {
    const match = SCP_LIKE.exec(text);
    // One letter before the colon is a Windows drive (`C:\repo`, `C:/repo`), not a host.
    if (!match || match[1]!.length < 2) return undefined;
    host = match[1]!;
    path = match[2]!;
  }
  host = host.toLowerCase();
  if (!host || host.startsWith(":")) return undefined;
  const segments = path.replace(/^\//, "").replace(/\/$/, "").split("/");
  const last = segments.length - 1;
  segments[last] = segments[last]!.replace(/\.git$/, "");
  if (segments.some((segment) => segment === "" || segment === "." || segment === ".." || /[\\\s]/.test(segment)))
    return undefined;
  const joined = segments.join("/");
  return `${host}/${CASE_INSENSITIVE_PATH_HOSTS.has(host) ? joined.toLowerCase() : joined}`;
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
