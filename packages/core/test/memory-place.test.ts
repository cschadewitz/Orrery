// Memory places (#1393, ADR 0012): a project is a workspace identity, a repo is the identity of
// the remote the workspace's checkout fetches from, and a session with no such remote is in no repo.
import { readdirSync, readFileSync } from "node:fs";
import { join, relative } from "node:path";
import { describe, expect, it } from "vitest";
import {
  featureEnabled,
  featureWarning,
  featuresAt,
  memorySessionPlace,
  parseOrreryConfig,
  placeContains,
  repoIdentity,
} from "../src/index.js";

describe("repoIdentity", () => {
  it.each([
    // github.com documents these as one repository: owner/name, case-insensitive, any transport.
    ["git@github.com:Owner/Repo.git", "github.com/owner/repo"],
    ["https://github.com/owner/repo", "github.com/owner/repo"],
    ["https://github.com/owner/repo.git/", "github.com/owner/repo"],
    ["https://user:token@github.com/owner/repo.git", "github.com/owner/repo"],
    ["ssh://git@github.com:22/owner/repo/", "github.com/owner/repo"],
    ["git+ssh://git@GitHub.com/owner/repo", "github.com/owner/repo"],
    ["  git@github.com:owner/repo.git\n", "github.com/owner/repo"],
    // Anywhere else: transport and path as written; only URL syntax is merged.
    ["git://example.org/group/sub/project.git", "git://example.org/group/sub/project.git"],
    ["https://GitLab.Example.com:8443/Group/Project", "https://gitlab.example.com:8443/Group/Project"],
    ["ssh://git@git.example.com:2222/team/app.git", "ssh://git.example.com:2222/team/app.git"],
    ["https://git.example.com:443/team/app", "https://git.example.com/team/app"],
    ["https://bot:secret@git.example.com/team/app", "https://git.example.com/team/app"],
    ["git@Git.Example.com:~alice/Team/App.git", "scp:git.example.com:~alice/Team/App.git"],
    ["git@git.example.com:/srv/Team/App", "scp:git.example.com:/srv/Team/App"],
    ["https://git.example.com/team/caf%C3%A9", "https://git.example.com/team/café"],
    ["work:/srv/owner/repo", "scp:work:/srv/owner/repo"],
    ["ssh://git@git.example.com/~alice/app", "ssh://git.example.com/~alice/app"],
    // github.com outside what it documents is treated like any other host.
    ["https://github.com:8443/owner/repo", "https://github.com:8443/owner/repo"],
    ["git://github.com/owner/repo.git", "git://github.com/owner/repo.git"],
    ["git@github.com:/owner/repo", "scp:github.com:/owner/repo"],
  ])("names %s as %s", (remote, identity) => {
    expect(repoIdentity(remote)).toBe(identity);
  });

  it.each([
    [undefined],
    [""],
    ["/srv/git/repo.git"],
    ["./repo"],
    ["../repo"],
    ["file:///srv/git/repo.git"],
    ["C:\\src\\repo"],
    ["C:/src/repo"],
    ["https://github.com/"],
    ["git@github.com:.git"],
    ["ftp://example.org/repo"],
    ["https://exa mple.org/repo"],
    ["https://git.example.com/group//project"],
    ["https://git.example.com/team/%E0%A4%A"],
    ["https://git.example.com/team/%ZZ"],
    ["https://git.example.com/team%2Fapp"],
    ["https://git.example.com/team/../app"],
    ["https://git.example.com/team/%2e%2e/app"],
    ["git@git.example.com:team/./app"],
    ["https://git.example.com/team/app?x=1"],
    ["https://git.example.com/team/app#main"],
    ["https://:8443/team/app"],
    ["https://github.com/owner"],
    ["https://github.com/owner/repo/tree"],
    ["git@github.com:owner/.git"],
    // Relative to the login's home off a documented host: one path, a repository per account.
    ["git@git.example.com:team/app"],
    ["alice@git.example.com:team/app"],
    ["git.example.com:team/app"],
    ["work:owner/repo"],
    ["git@git.example.com:~/team/app"],
    ["ssh://alice@git.example.com/~/team/app"],
  ])("names no repo for %s", (remote) => {
    expect(repoIdentity(remote)).toBeUndefined();
  });

  it("keeps distinct remotes distinct wherever no documented rule makes them one repository", () => {
    const remotes = [
      "https://git.example.com/team/app",
      "https://git.example.com/team/app.git",
      "https://git.example.com/team/app/",
      "http://git.example.com/team/app",
      "ssh://git@git.example.com/team/app",
      "git://git.example.com/team/app",
      "git@git.example.com:~alice/team/app",
      "git@git.example.com:~bob/team/app",
      "git@git.example.com:/team/app",
      "https://git.example.com:8443/team/app",
      "ssh://git@git.example.com:2222/team/app",
      "https://git.example.com/Team/App",
      "https://git.example.org/team/app",
      "https://git.example.com/team/app-two",
      "https://github.com/team/app",
    ];
    const identities = remotes.map(repoIdentity);
    expect(identities.every((identity) => identity !== undefined)).toBe(true);
    expect(new Set(identities).size).toBe(remotes.length);
  });

  it("merges github.com spellings only because github.com documents them as one repository", () => {
    const remotes = [
      "https://github.com/Team/App",
      "https://github.com/team/app.git",
      "ssh://git@github.com/team/app",
      "git@github.com:team/app.git",
    ];
    expect(new Set(remotes.map(repoIdentity))).toEqual(new Set(["github.com/team/app"]));
  });

  it("never lets two accounts' login-relative paths share an identity", () => {
    expect(repoIdentity("alice@git.example.com:team/app")).toBeUndefined();
    expect(repoIdentity("bob@git.example.com:team/app")).toBeUndefined();
    // github.com documents a relative SCP path as owner/name, whatever the login.
    expect(repoIdentity("git@github.com:team/app")).toBe("github.com/team/app");
  });

  it.each(["constructor", "__proto__", "toString", "hasOwnProperty", "valueOf"])(
    "treats a host named %s as an ordinary host, without throwing",
    (host) => {
      expect(() => repoIdentity(`git@${host}:team/app`)).not.toThrow();
      expect(() => repoIdentity(`ssh://git@${host}/team/app`)).not.toThrow();
      expect(repoIdentity(`ssh://git@${host}/team/app`)).toBe(`ssh://${host.toLowerCase()}/team/app`);
    },
  );

  it("returns no identity for malformed input instead of throwing", () => {
    for (const remote of ["https://%", "https://[::1", "ssh://git@host:99999/r", "https://h/%", "\u0000", "::"])
      expect(() => repoIdentity(remote)).not.toThrow();
    expect(repoIdentity("https://h/%")).toBeUndefined();
  });

  it("never keeps a credential from the remote", () => {
    expect(repoIdentity("https://x-access-token:ghs_SECRET@github.com/o/r.git")).not.toMatch(/secret|token/i);
  });
});

describe("a session's place", () => {
  it("is its workspace, and its repo when the remote names one", () => {
    expect(memorySessionPlace("ws-a", "git@github.com:o/r.git")).toEqual({ workspace: "ws-a", repo: "github.com/o/r" });
    expect(memorySessionPlace("ws-a", "/local/path")).toEqual({ workspace: "ws-a" });
    expect(memorySessionPlace("ws-a")).toEqual({ workspace: "ws-a" });
  });

  it("is never inside a repo place when it has no repo", () => {
    expect(placeContains({ kind: "repo", repo: "github.com/o/r" }, { workspace: "ws-a" })).toBe(false);
    expect(placeContains({ kind: "project", workspace: "ws-a" }, { workspace: "ws-a" })).toBe(true);
  });
});

describe("the project-memory flag", () => {
  it("is experimental (#1814): off by default, on only by an owner opt-in, with a warning", () => {
    expect(featuresAt("experimental").map((flag) => flag.name)).toContain("project-memory");
    expect(featureWarning("project-memory")).toMatch(/experimental/);
    expect(featureWarning("project-memory")).toMatch(/model provider/);
    expect(featureEnabled("project-memory", { env: {} })).toBe(false);
    expect(featureEnabled("project-memory", { env: { ORRERY_EXPERIMENTAL: "project-memory" } })).toBe(true);
    expect(featureEnabled("project-memory", { env: {}, optIns: { "project-memory": true } })).toBe(true);
    // The incubating switch no longer reaches it, not even `all`.
    expect(featureEnabled("project-memory", { env: { ORRERY_INCUBATING: "project-memory" } })).toBe(false);
    expect(featureEnabled("project-memory", { env: { ORRERY_INCUBATING: "all" } })).toBe(false);
    expect(parseOrreryConfig({ experimental: { "project-memory": true } }).experimental).toEqual({
      "project-memory": true,
    });
  });

  it("changes nothing in core while it is off: only the barrels import the memory code", () => {
    const src = join(import.meta.dirname, "../src");
    const files = (dir: string): string[] =>
      readdirSync(dir, { withFileTypes: true }).flatMap((d) =>
        d.isDirectory() ? files(join(dir, d.name)) : d.name.endsWith(".ts") ? [join(dir, d.name)] : [],
      );
    const importers = files(src)
      .map((file) => relative(src, file).replaceAll("\\", "/"))
      .filter((file) => !file.startsWith("memory/") && !file.startsWith("model/memory"))
      .filter((file) =>
        /from "\.{1,2}\/(?:[\w-]+\/)*(?:memory(?:-events)?|memory\/[\w-]+)(?:\/index)?\.js"/.test(
          readFileSync(join(src, file), "utf8"),
        ),
      );
    expect(importers.sort()).toEqual(["index.ts", "schemas.ts"]);
  });
});
