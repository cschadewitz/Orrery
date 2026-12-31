/**
 * The peer collaboration live cases (#1856: two agents, peers-live-1856.test.ts; five agents,
 * peers-live-five-1856.test.ts), the one-off workflow ones (#2441, #2447) and the evals one (#2477)
 * run only behind their capped proxy (Cal on PR 2366). Asked for live without a usable key file, each must
 * fail before it starts any daemon or agent: never fall back to a signed-in Claude Code outside the
 * proxy's call, output and cost limits. This runs each live case in a child vitest with a stand-in
 * `claude`, and a stand-in ACP adapter, that leave a mark if they are ever started; no key, no
 * network and no spend.
 */
import { spawnSync } from "node:child_process";
import { chmodSync, existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, describe, expect, it } from "vitest";

const ROOT = resolve(fileURLToPath(new URL("../../..", import.meta.url)));
/** Each live case, with the prefix of its own switch and names. */
const SUITES = [
  ["packages/cli/test/peers-live-1856.test.ts", "ORRERY_PEERS_LIVE"],
  ["packages/cli/test/peers-live-five-1856.test.ts", "ORRERY_PEERS_LIVE"],
  ["packages/cli/test/one-off-graph-authoring-2441.test.ts", "ORRERY_ONE_OFF_GRAPHS_LIVE"],
  ["packages/cli/test/one-off-run-2447.test.ts", "ORRERY_ONE_OFF_RUN_LIVE"],
  ["packages/cli/test/evals-live-2477.test.ts", "ORRERY_EVALS_LIVE"],
] as const;
const REFUSED = "the live case runs only behind its capped proxy";

describe.runIf(process.platform === "linux")(
  "a live case without its capped proxy (#1856, #2441, #2447, #2477)",
  () => {
    const dir = mkdtempSync(join(tmpdir(), "orrery-peers-live-guard-"));
    const mark = join(dir, "claude-started");
    const claude = join(dir, "claude");
    writeFileSync(claude, `#!/bin/sh\ntouch ${JSON.stringify(mark)}\nexit 1\n`);
    chmodSync(claude, 0o755);
    const adapter = join(dir, "adapter.mjs");
    writeFileSync(adapter, `import { writeFileSync } from "node:fs";\nwriteFileSync(${JSON.stringify(mark)}, "");\n`);
    afterAll(() => rmSync(dir, { recursive: true, force: true }));

    const runLive = (suite: string, prefix: string, keyFile: string | undefined) => {
      const env: NodeJS.ProcessEnv = {
        ...process.env,
        [prefix]: "1",
        ORRERY_CLAUDE_SDK_CLAUDE: claude,
        ORRERY_CLAUDE_ADAPTER: adapter,
      };
      delete env[`${prefix}_KEY_FILE`];
      if (keyFile !== undefined) env[`${prefix}_KEY_FILE`] = keyFile;
      // Point the run anywhere but a real provider, in case a regression reached it.
      env[`${prefix}_UPSTREAM`] = "http://127.0.0.1:9";
      delete env["ANTHROPIC_API_KEY"];
      delete env["VITEST"];
      delete env["VITEST_POOL_ID"];
      delete env["VITEST_WORKER_ID"];
      const r = spawnSync(
        process.execPath,
        [join(ROOT, "node_modules/vitest/vitest.mjs"), "run", suite, "--reporter=default"],
        {
          cwd: ROOT,
          env,
          encoding: "utf8",
          timeout: 120_000,
        },
      );
      return { status: r.status, out: `${r.stdout}\n${r.stderr}` };
    };

    it.each(
      SUITES.flatMap(([suite, prefix]) =>
        (
          [
            ["no key file named", undefined],
            ["a key file that does not exist", join(dir, "missing")],
            ["an empty key file", join(dir, "empty")],
          ] as const
        ).map(([what, keyFile]) => [suite, what, prefix, keyFile] as const),
      ),
    )("%s refuses with %s and starts no agent", { timeout: 150_000 }, (suite, _, prefix, keyFile) => {
      if (keyFile?.endsWith("empty")) writeFileSync(keyFile, "");
      const { status, out } = runLive(suite, prefix, keyFile);
      expect(status, out).not.toBe(0);
      expect(out).toContain(REFUSED);
      expect(existsSync(mark)).toBe(false);
    });
  },
);
