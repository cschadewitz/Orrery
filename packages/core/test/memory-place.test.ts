// Memory places (#1393, ADR 0012): a project is a workspace identity, a repo is the identity of
// the remote the workspace's checkout fetches from, and a session with no such remote is in no repo.
import { readdirSync, readFileSync } from "node:fs";
import { join, relative } from "node:path";
import { describe, expect, it } from "vitest";
import { featureEnabled, featuresAt, memorySessionPlace, placeContains, repoIdentity } from "../src/index.js";

describe("repoIdentity", () => {
  it.each([
    ["git@github.com:Owner/Repo.git", "github.com/owner/repo"],
    ["https://github.com/owner/repo", "github.com/owner/repo"],
    ["https://github.com/owner/repo.git/", "github.com/owner/repo"],
    ["https://user:token@github.com/owner/repo.git", "github.com/owner/repo"],
    ["ssh://git@github.com:22/owner/repo/", "github.com/owner/repo"],
    ["git+ssh://git@GitHub.com/owner/repo", "github.com/owner/repo"],
    ["git://example.org/group/sub/project.git", "example.org/group/sub/project"],
    ["https://GitLab.Example.com:8443/Group/Project", "gitlab.example.com:8443/Group/Project"],
    ["ssh://git@git.example.com:2222/team/app.git", "git.example.com:2222/team/app"],
    ["https://git.example.com:443/team/app", "git.example.com/team/app"],
    ["git@git.example.com:Team/App.git", "git.example.com/Team/App"],
    ["https://git.example.com/team/caf%C3%A9", "git.example.com/team/café"],
    ["work:owner/repo", "work/owner/repo"],
    ["  git@github.com:owner/repo.git\n", "github.com/owner/repo"],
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
  ])("names no repo for %s", (remote) => {
    expect(repoIdentity(remote)).toBeUndefined();
  });

  it("keeps separate origins separate: another port, another case on a case-sensitive host, another host", () => {
    const identities = [
      "https://git.example.com/team/app",
      "https://git.example.com:8443/team/app",
      "ssh://git@git.example.com:2222/team/app",
      "https://git.example.com/Team/App",
      "https://git.example.org/team/app",
      "https://git.example.com/team/app-two",
    ].map(repoIdentity);
    expect(identities.every((identity) => identity !== undefined)).toBe(true);
    expect(new Set(identities).size).toBe(identities.length);
  });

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
  it("is registered as incubating and is off by default", () => {
    expect(featuresAt("incubating").map((flag) => flag.name)).toContain("project-memory");
    expect(featureEnabled("project-memory", { env: {} })).toBe(false);
    expect(featureEnabled("project-memory", { env: { ORCA_INCUBATING: "all" } })).toBe(true);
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
