/** #1933: `orrery validate` reports every invalid hook by its path, and never a value from the file. */
import { mkdir, mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { commands, type CommandContext } from "../src/commands/index.js";

let base: string;
beforeAll(async () => {
  base = await realpath(await mkdtemp(join(tmpdir(), "orrery-validate-hooks-")));
  await mkdir(join(base, "hooks"));
  await writeFile(join(base, "hooks", "ok.sh"), "#!/bin/sh\n");
});
afterAll(async () => {
  await rm(base, { recursive: true, force: true });
});
beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
});
afterEach(() => {
  vi.unstubAllEnvs();
});

function ctx(cwd: string): CommandContext & { lines: string[] } {
  const lines: string[] = [];
  return { cwd, flags: { quiet: true }, positionals: [], out: (l) => lines.push(l), err: () => {}, lines };
}

async function workspace(name: string, config: string): Promise<string> {
  const dir = join(base, name);
  await mkdir(join(dir, "workflows"), { recursive: true });
  await writeFile(join(dir, "orrery.config.yaml"), config);
  return dir;
}

describe("orrery validate with hooks (#1933)", () => {
  it("names every invalid hook by its path and prints no value from the file", async () => {
    const dir = await workspace(
      "invalid",
      `version: 3
templates: []
hooks:
  list:
    - { id: fine, event: run.finished, http: { url: "https://hooks.example.com/ok" } }
    - { id: two, event: run.finished, http: { url: "https://hooks.example.com/ok" }, env: { MODE: "literal-canary-value" } }
    - { id: regex, event: tool.pre, match: { tool: "^psql-canary$" }, command: { program: /opt/canary-program } }
    - { id: fixed, event: permission.request, onFailure: continue, command: { program: /opt/canary-program } }
    - { id: slow, event: tool.pre, timeout: 600, command: { program: /opt/canary-program } }
`,
    );
    const c = ctx(dir);
    expect(await commands.validate!.run(c)).toBe(1);
    expect(c.lines[0]).toBe("FAIL configuration");
    const text = c.lines.join("\n");
    expect(text).toContain("error   hooks.list[2].match.tool:");
    expect(text).toContain("error   hooks.list[3].onFailure:");
    expect(text).toContain("error   hooks.list[4].timeout:");
    for (const value of ["literal-canary-value", "^psql-canary$", "canary-program", "hooks.example.com"])
      expect(text).not.toContain(value);
  });

  it("refuses a hook program inside the workspace, by path", async () => {
    const dir = await workspace(
      "inside",
      `version: 3
templates: []
hooks:
  list:
    - { id: outside, event: run.finished, command: { program: ${join(base, "hooks", "ok.sh")} } }
    - { id: inside, event: run.finished, command: { program: "\${ORRERY_HOOKS_DIR}/x.sh" } }
`,
    );
    const c = ctx(dir);
    expect(await commands.validate!.run(c)).toBe(1);
    expect(c.lines).toContain("FAIL hooks");
    const errors = c.lines.filter((line) => line.includes("error"));
    expect(errors).toEqual([
      expect.stringMatching(/^ {5}error {3}hooks\.list\[1\]\.command\.program: .*workspace\.root/),
    ]);
    expect(errors.join("\n")).not.toContain(base);
  });

  it("names the flag when it is off", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    const dir = await workspace("flag-off", "version: 3\ntemplates: []\nhooks: { list: [] }\n");
    const c = ctx(dir);
    expect(await commands.validate!.run(c)).toBe(1);
    expect(c.lines.join("\n")).toMatch(/error {3}hooks: .*ORRERY_EXPERIMENTAL=hooks/);
  });
});
