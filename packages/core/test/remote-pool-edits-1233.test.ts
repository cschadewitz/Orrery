import { describe, expect, it } from "vitest";
import { remoteIdFor, withRemote, workflowsDelegatedTo, type RemoteDaemonSpec } from "../src/index.js";

const remote: RemoteDaemonSpec = {
  id: "build-1",
  destination: "ci@build-1.example.ts.net",
  serverCommand: "/home/ci/.local/share/orca-server/orca",
};

/** Applies edits to a plain object the way `config.set { edits }` does to the YAML document. */
function apply(document: Record<string, unknown> | undefined, plan: ReturnType<typeof withRemote>) {
  if (plan.kind !== "edits") throw new Error(plan.kind);
  const next: Record<string, unknown> = structuredClone(document ?? {});
  for (const edit of plan.edits) {
    let parent: any = next;
    for (const key of edit.path.slice(0, -1)) parent = parent[key];
    const last = edit.path[edit.path.length - 1]!;
    if (edit.kind === "set") parent[last] = structuredClone(edit.value);
    else parent[last].splice(edit.index, 0, structuredClone(edit.value));
  }
  return next;
}

describe("withRemote (#1233 step 6)", () => {
  it("adds the remote and a new pool to an empty document, then has nothing left to do", () => {
    const plan = withRemote(undefined, remote, "builders");
    expect(plan).toEqual({
      kind: "edits",
      edits: [
        { kind: "set", path: ["remotes"], value: [remote] },
        { kind: "set", path: ["pools"], value: [{ id: "builders", remotes: ["build-1"] }] },
      ],
    });
    const after = apply(undefined, plan);
    expect(withRemote(after, remote, "builders")).toEqual({ kind: "current" });
  });

  it("appends to existing lists and joins an existing pool once", () => {
    const document = {
      remotes: [{ id: "old", destination: "me@old" }],
      pools: [{ id: "builders", remotes: ["old"] }],
    };
    const plan = withRemote(document, remote, "builders");
    expect(plan).toEqual({
      kind: "edits",
      edits: [
        { kind: "insert", path: ["remotes"], index: 1, value: remote },
        { kind: "insert", path: ["pools", 0, "remotes"], index: 1, value: "build-1" },
      ],
    });
    const after = apply(document, plan);
    expect(after.pools).toEqual([{ id: "builders", remotes: ["old", "build-1"] }]);
    expect(withRemote(after, remote, "builders")).toEqual({ kind: "current" });
  });

  it("treats a missing remotePort as 6722 and ignores the display name", () => {
    expect(withRemote({ remotes: [{ ...remote, name: "Build", remotePort: 6722 }] }, remote)).toEqual({
      kind: "current",
    });
  });

  it("never takes an entry with another credential for the machine being added", () => {
    const plan = withRemote({ remotes: [{ ...remote, credentialFile: "auth/narrow.token" }] }, remote, "builders");
    expect(plan).toMatchObject({ kind: "conflict", reason: expect.stringContaining("already points somewhere else") });
    expect(
      withRemote({ remotes: [{ ...remote, credentialFile: "a.token" }] }, { ...remote, credentialFile: "a.token" }),
    ).toEqual({
      kind: "current",
    });
  });

  it("never rewrites an entry that says something else", () => {
    const plan = withRemote({ remotes: [{ ...remote, destination: "ci@elsewhere" }] }, remote);
    expect(plan.kind).toBe("conflict");
    expect(withRemote({ remotes: [{ id: "mine", destination: remote.destination }] }, remote)).toMatchObject({
      kind: "conflict",
      reason: expect.stringContaining("already the remote mine"),
    });
    expect(withRemote({ remotes: "x" }, remote).kind).toBe("conflict");
    expect(withRemote({ remotes: [remote], pools: [{ id: "builders", remotes: "x" }] }, remote, "builders").kind).toBe(
      "conflict",
    );
    expect(withRemote(undefined, remote, "Not An Id").kind).toBe("conflict");
    expect(withRemote(["list"], remote).kind).toBe("conflict");
  });
});

describe("remoteIdFor", () => {
  it("takes the host label in the id alphabet, unique against taken ids", () => {
    expect(remoteIdFor("ci@Build_1.example.ts.net", new Set())).toBe("build-1");
    expect(remoteIdFor("build-1.example.ts.net", new Set(["build-1"]))).toBe("build-1-2");
    expect(remoteIdFor("---", new Set())).toBe("remote");
    expect(remoteIdFor(`${"-".repeat(50_000)}x`, new Set())).toBe("x");
    expect(remoteIdFor("-build-", new Set())).toBe("build");
  });
});

describe("workflowsDelegatedTo (#1237)", () => {
  it("counts agents that name the remote and agents whose pool lists it", () => {
    const config = {
      agents: [
        { type: "orca-daemon", profile: "build-1", workflow: "b" },
        { type: "orca-daemon", pool: "builders", workflow: "a" },
        { type: "orca-daemon", pool: "other", workflow: "z" },
        { type: "orca-daemon", pool: "builders", workflow: "a" },
        { type: "acp" },
      ],
      pools: [
        { id: "builders", remotes: ["old", "build-1"] },
        { id: "other", remotes: ["old"] },
      ],
    };
    expect(workflowsDelegatedTo(config, "build-1")).toEqual(["a", "b"]);
    expect(workflowsDelegatedTo(config, "old")).toEqual(["a", "z"]);
    expect(workflowsDelegatedTo({ agents: config.agents }, "build-1")).toEqual(["b"]);
  });
});
