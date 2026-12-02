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

/**
 * The identity of a repository from a git remote URL: `host/path`, all lower case, without user
 * name, password, port, scheme or a trailing `.git` or `/`. So
 * `git@github.com:Owner/Repo.git`, `https://user:token@github.com/owner/repo` and
 * `ssh://git@github.com:22/owner/repo/` are all `github.com/owner/repo`.
 *
 * `undefined` for a remote that names no host (a path, `file://`, a Windows drive): such a
 * remote is the same text on no other machine, so it identifies nothing. An SSH host alias stays
 * as written (`work:owner/repo` is `work/owner/repo`); git resolves it, ORCA does not.
 */
export function repoIdentity(remote: string | undefined): string | undefined {
  const text = remote?.trim();
  if (!text) return undefined;
  let host: string;
  let path: string;
  if (/^[a-z][a-z0-9+.-]*:\/\//i.test(text)) {
    let url: URL;
    try {
      url = new URL(text);
    } catch {
      return undefined;
    }
    if (!["https:", "http:", "ssh:", "git:", "git+ssh:", "ssh+git:"].includes(url.protocol)) return undefined;
    host = url.hostname;
    path = decodeURIComponent(url.pathname);
  } else {
    const match = SCP_LIKE.exec(text);
    // One letter before the colon is a Windows drive (`C:\repo`, `C:/repo`), not a host.
    if (!match || match[1]!.length < 2) return undefined;
    host = match[1]!;
    path = match[2]!;
  }
  const segments = path
    .split("/")
    .filter((segment) => segment !== "")
    .map((segment, index, all) => (index === all.length - 1 ? segment.replace(/\.git$/i, "") : segment))
    .filter((segment) => segment !== "");
  if (!host || segments.length === 0) return undefined;
  return `${host}/${segments.join("/")}`.toLowerCase();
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
