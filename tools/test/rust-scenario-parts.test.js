/** The scenarios of rust/conformance/compare.mjs, dealt out to machines and lanes: each is played exactly once. */
import { spawnSync } from "node:child_process";
import { chmodSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { FIXED_PORTS, MINUTES, partOf } from "../../rust/conformance/compare/parts.mjs";

const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");
const { jobs } = parse(readFileSync(new URL("../../.github/workflows/rust-daemon.yml", import.meta.url), "utf8"));
const SCENARIOS = new URL("../../rust/conformance/compare/scenarios/", import.meta.url);
const names = readdirSync(SCENARIOS)
  .filter((name) => name.endsWith(".mjs"))
  .map((name) => name.slice(0, -4));

const choose = jobs.systems.steps.find(({ id }) => id === "choose").run;
const plans = [
  ...choose.match(/scenarios: \(if \$all then shares\((.*?\])\) else/)[1].matchAll(/os: "([^"]+)", n: (\d+)/g),
].map((plan) => [plan[1], Number(plan[2])]);

it("plans all three systems", () => {
  expect(plans.map(([os]) => os).toSorted()).toEqual(["macos-15", "ubuntu-24.04", "windows-2025"]);
});

/** How many comparisons play beside each other on a machine, as the job says it. */
const compare = jobs.scenarios.steps.find(({ name }) => name === "Compare");
const [, alone, one, others] = compare.env.LANES.match(/^\$\{\{ matrix\.os == '([^']+)' && (\d) \|\| (\d) \}\}$/);
const lanesOn = (os) => Number(os === alone ? one : others);

it("plays one comparison at a time on Windows, and two elsewhere", () => {
  expect(plans.map(([os]) => [os, lanesOn(os)])).toEqual(
    expect.arrayContaining([
      ["windows-2025", 1],
      ["ubuntu-24.04", 2],
      ["macos-15", 2],
    ]),
  );
});

it.each(plans)("plays every scenario once on %s, over %i machines and their lanes", (os, machines) => {
  const count = lanesOn(os);
  const played = [];
  for (let machine = 1; machine <= machines; machine += 1) {
    const share = `${machine}/${machines}`;
    const lanes = Array.from({ length: count }, (_, lane) => partOf(names, share, `${lane + 1}/${count}`));
    expect(lanes.flat().toSorted(), share).toEqual(partOf(names, share).toSorted());
    for (const lane of lanes) expect(lane.length, share).toBeGreaterThan(0);
    for (const lane of lanes.slice(1)) expect(lane.filter((name) => FIXED_PORTS.has(name))).toEqual([]);
    played.push(...lanes.flat());
  }
  expect(played.toSorted()).toEqual(names.toSorted());
});

it("knows only scenarios that exist", () => {
  for (const name of [...FIXED_PORTS, ...Object.keys(MINUTES)]) expect(names, name).toContain(name);
});

it("keeps every scenario that names a port in the first lane", () => {
  /** Numbers that look like a port and that nothing listens on or connects to. */
  const HARMLESS = {
    "raw-http": "a Host header that names a port",
    "judge-claude": "an address that a judged command names",
    peers: "the text of a message",
    "peers-random": "the text of a message",
  };
  const port = /(?:\bport\w*"?\s*[:=,]?\s*"?|[\w.\]}]:)[1-9]\d{3,4}\b(?!\d|[-:]\d)/i;
  const naming = names.filter((name) =>
    readFileSync(new URL(`${name}.mjs`, SCENARIOS), "utf8")
      .split("\n")
      .some((line) => port.test(line)),
  );
  expect(naming.filter((name) => !FIXED_PORTS.has(name) && !HARMLESS[name])).toEqual([]);
});

describe.skipIf(process.platform === "win32")("the job that plays the lanes", () => {
  const { run } = compare;
  const play = (body, LANES = "2") => {
    const temp = mkdtempSync(join(tmpdir(), "rust-lanes-"));
    try {
      mkdirSync(join(temp, "bin"));
      mkdirSync(join(temp, "daemon"));
      writeFileSync(join(temp, "daemon", "orrery-daemon"), "");
      // Stands in for `node ... --lane N/2`.
      writeFileSync(join(temp, "bin", "node"), `#!/bin/bash\nlane="\${@: -1}"\n${body}\n`);
      chmodSync(join(temp, "bin", "node"), 0o755);
      const env = { PATH: `${join(temp, "bin")}:${process.env.PATH}`, RUNNER_TEMP: temp, SHARE: "1/8", LANES };
      return spawnSync("bash", ["-eo", "pipefail", "-c", run], { encoding: "utf8", env });
    } finally {
      rmSync(temp, { recursive: true, force: true });
    }
  };

  it("shows both lanes' output, errors too, each line with its lane", () => {
    const done = play('echo "same $lane"; echo "note $lane" >&2; printf "no newline"');
    expect(done.status, done.stderr).toBe(0);
    for (const lane of [1, 2])
      for (const line of [`same ${lane}/2`, `note ${lane}/2`, "no newline"])
        expect(done.stdout).toContain(`lane ${lane} | ${line}\n`);
  });

  it("plays the whole share in one lane where there is only one, and fails when that does", () => {
    const done = play('echo "same $lane"', "1");
    expect(done.status, done.stderr).toBe(0);
    expect(done.stdout).toBe("lane 1 | same 1/1\n");
    const failed = play("exit 3", "1");
    expect(failed.status).toBe(1);
    expect(failed.stdout).toContain("::error::lane 1 failed");
  });

  it.each(["1/2", "2/2"])("fails when lane %s does, after the other has finished", (failing) => {
    const done = play(`if [ "$lane" = ${failing} ]; then exit 3; fi; sleep 0.3; echo finished`);
    expect(done.status).toBe(1);
    expect(done.stdout).toContain("| finished\n");
    expect(done.stdout).toContain(`::error::lane ${failing[0]} failed`);
  });
});
