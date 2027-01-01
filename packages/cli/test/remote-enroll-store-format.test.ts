/**
 * `orrery remote enroll` in a new workspace stamps the store's format before it writes into the
 * store. Enrolling writes the workspace identity (the principal the remote issues to names it)
 * and the delegation receipts. Before this, a store holding only that identity had no format
 * marker, and the first `orrery serve` refused it as written "by an Orrery release before 0.7"
 * (CARRYOVER_REQUIRED), the order docs/daemon-dashboard.md gives for a hub.
 *
 * The remote here is unreachable on purpose: the store is written before anything is sent, which
 * is exactly when the stamp has to be in place. Needs `pnpm run build` (it runs the compiled CLI).
 */
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { enterStoreFormat, STORE_FORMAT_FILE, workspaceIdentity } from "@orrery/store";
import { CLI_ENTRY } from "@orrery/testing/two-daemons";

const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

function workspace(): string {
  const dir = mkdtempSync(join(tmpdir(), "orrery-enroll-store-"));
  dirs.push(dir);
  writeFileSync(
    join(dir, "orrery.config.yaml"),
    [
      "version: 1",
      "remotes:",
      "  - id: member",
      "    name: Member",
      // Nothing listens here: the enrollment fails at its first connection.
      "    destination: nobody@127.0.0.1",
      "    sshPort: 9",
      "    remotePort: 6722",
      "",
    ].join("\n"),
  );
  return dir;
}

describe("remote enroll in a new workspace", () => {
  it("leaves a store the next serve opens, not one it calls older than 0.7", async () => {
    const dir = workspace();
    const run = spawnSync(
      process.execPath,
      [CLI_ENTRY, "remote", "enroll", "member", "--host-key", `SHA256:${"A".repeat(43)}`],
      { cwd: dir, encoding: "utf8", env: { PATH: process.env.PATH ?? "", HOME: dir }, timeout: 60_000 },
    );
    expect(run.status, run.stderr).not.toBe(0);
    const store = join(dir, ".orrery");
    expect(existsSync(join(store, STORE_FORMAT_FILE)), run.stderr).toBe(true);
    // What `serve` asks first: the store is in the current format, so it opens as it is.
    await expect(enterStoreFormat(store, { appVersion: "test", mode: "read" })).resolves.toMatchObject({
      status: "current",
    });
  });

  it("is needed: an identity alone in an unstamped store reads as a store from before 0.7", async () => {
    const store = join(workspace(), ".orrery");
    await workspaceIdentity(store);
    await expect(enterStoreFormat(store, { appVersion: "test", mode: "read" })).rejects.toMatchObject({
      reason: "CARRYOVER_REQUIRED",
    });
  });
});
