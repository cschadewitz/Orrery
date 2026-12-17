/**
 * The tailnet manual run's read-only proof (#1902): `daemon-row.mjs` says `readOnly=true` only for a
 * row that advertises `list_runs` and nothing outside the reviewed read-only inventory, and
 * `tailnet-manual.sh` stops at its `reachable` step otherwise, before it records anything. The
 * inventory is held equal to what a linked daemon can offer under the shared registry, so a new
 * tool there fails here until it is reviewed. No tailnet, daemon or model is involved: the CLI is a
 * stand-in that prints a fixture.
 */
import { spawnSync } from "node:child_process";
import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, describe, expect, it } from "vitest";
import { OPERATOR_TOOLS } from "@orrery/protocol";
import { linkedDaemonTools } from "../../packages/daemon/src/coordinator/linked-daemons.ts";
import {
  READ_ONLY_INVENTORY,
  REQUIRED_READ_TOOLS,
  assessTools,
  daemonRow,
} from "../coordinator-topology/daemon-row.mjs";

const ROOT = fileURLToPath(new URL("../..", import.meta.url));
const FIXTURES = join(ROOT, "tools/test/fixtures/coordinator-topology-1902");
const SCRIPT = join(ROOT, "tools/coordinator-topology/tailnet-manual.sh");
const DAEMON_ROW = join(ROOT, "tools/coordinator-topology/daemon-row.mjs");
const fixture = (name) => readFileSync(join(FIXTURES, name), "utf8");
const fields = (lines) =>
  Object.fromEntries(lines.split("\n").map((l) => [l.slice(0, l.indexOf("=")), l.slice(l.indexOf("=") + 1)]));

describe("the reviewed read-only inventory", () => {
  it("is exactly what a linked daemon can offer the coordinator, every tool a registry read", () => {
    const methods = [...new Set(OPERATOR_TOOLS.map((t) => t.method))];
    const collections = [...new Set(OPERATOR_TOOLS.flatMap((t) => (t.collection ? [t.collection] : [])))];
    // Everything listed and permitted: the most a linked daemon's answer can make the probe offer.
    const most = linkedDaemonTools({ methods }, { operations: [], allOperations: methods, collections });
    expect([...READ_ONLY_INVENTORY].sort()).toEqual([...most].sort());
    for (const name of READ_ONLY_INVENTORY) {
      expect(OPERATOR_TOOLS.find((t) => t.name === name)?.effect, name).toBe("read");
    }
    expect(READ_ONLY_INVENTORY).not.toContain("list_daemons");
    for (const name of REQUIRED_READ_TOOLS) expect(READ_ONLY_INVENTORY).toContain(name);
  });

  it("holds none of the registry's message, mutate or run tools", () => {
    const changes = OPERATOR_TOOLS.filter((t) => t.effect !== "read").map((t) => t.name);
    expect(changes.length).toBeGreaterThan(0);
    for (const name of changes) expect(READ_ONLY_INVENTORY).not.toContain(name);
  });
});

describe("assessTools", () => {
  it.each([
    [undefined, "no tool list"],
    [null, "no tool list"],
    ["list_runs", "tool list is not a list"],
    [[], "no tools advertised"],
    [["list_runs", "purge_store"], "not in the read-only inventory: purge_store"],
    [["list_runs", "cancel_run"], "not in the read-only inventory: cancel_run"],
    [["list_runs", 7], "not in the read-only inventory: (number)"],
    [["list_runs", "bad name\n"], "not in the read-only inventory: bad?name?"],
    [["list_steps", "get_events"], "required read missing: list_runs"],
  ])("refuses %j: %s", (tools, problem) => {
    expect(assessTools(tools)).toEqual({ readOnly: false, problem });
  });

  it("accepts list_runs with other inventory reads", () => {
    expect(assessTools(["list_runs"])).toEqual({ readOnly: true, problem: "none" });
    expect(assessTools([...READ_ONLY_INVENTORY])).toEqual({ readOnly: true, problem: "none" });
  });
});

describe("daemonRow", () => {
  it.each([
    ["tools-absent.json", "false", "0", "no tool list"],
    ["tools-empty.json", "false", "0", "no tools advertised"],
    ["tools-unknown.json", "false", "3", "not in the read-only inventory: purge_store"],
    ["tools-change.json", "false", "2", "not in the read-only inventory: cancel_run"],
    ["tools-no-list-runs.json", "false", "2", "required read missing: list_runs"],
    ["tools-read-only.json", "true", "5", "none"],
  ])("%s: readOnly=%s", (name, readOnly, count, problem) => {
    const row = fields(daemonRow(fixture(name), "linked-1"));
    expect(row).toMatchObject({ listed: "yes", link: "dial", reachable: "true", tools: count, readOnly });
    expect(row.toolsProblem).toBe(problem);
  });

  it("says when the remote is not listed", () => {
    expect(daemonRow(fixture("tools-read-only.json"), "elsewhere")).toBe("listed=no");
  });

  it("runs as a filter on the list's JSON", () => {
    const result = spawnSync(process.execPath, [DAEMON_ROW, "linked-1"], {
      input: fixture("tools-unknown.json"),
      encoding: "utf8",
    });
    expect(result.status).toBe(0);
    expect(fields(result.stdout.trim())).toMatchObject({ readOnly: "false", tools: "3" });
  });
});

describe.skipIf(process.platform === "win32")("tailnet-manual.sh reachable step", () => {
  const dir = mkdtempSync(join(tmpdir(), "orrery-topology-1902-"));
  afterAll(() => rmSync(dir, { recursive: true, force: true }));

  /** Runs the script with a CLI stand-in whose `coordinator daemons --json` prints `name`. */
  function run(name) {
    const cli = join(dir, `orrery-${name}`);
    writeFileSync(
      cli,
      [
        "#!/usr/bin/env bash",
        'case "$1 $2" in',
        '  "remote enroll") echo "{}" ;;',
        `  "coordinator daemons") cat ${JSON.stringify(join(FIXTURES, name))} ;;`,
        "  *) exit 3 ;;",
        "esac",
        "",
      ].join("\n"),
    );
    chmodSync(cli, 0o755);
    return spawnSync("bash", [SCRIPT, "linked-1"], {
      env: { ...process.env, ORRERY: cli, ORRERY_EXPERIMENTAL: "coordinator", ORRERY_INCUBATING: "coordinator-remote" },
      input: "",
      encoding: "utf8",
    });
  }

  it.each([
    ["tools-absent.json", "no tool list"],
    ["tools-empty.json", "no tools advertised"],
    ["tools-unknown.json", "not in the read-only inventory: purge_store"],
    ["tools-no-list-runs.json", "required read missing: list_runs"],
  ])("stops on %s without claiming read tools", (name, problem) => {
    const result = run(name);
    expect(result.status).toBe(1);
    expect(result.stderr).toContain(`FAILED at reachable (tools not proven read-only: ${problem})`);
    expect(result.stdout).not.toContain("read-only inventory, list_runs among them");
  });

  it("records the reviewed read tools for a read-only row and goes on to the away step", () => {
    const result = run("tools-read-only.json");
    expect(result.stdout).toContain("5 tools, all in the reviewed read-only inventory, list_runs among them");
    expect(result.stdout).toContain("away: take the remote off the tailnet");
    // No one is there to press Enter: the prompt's read ends the run here.
    expect(result.stderr).not.toContain("FAILED at reachable");
  });
});
