/**
 * The peer collaboration live cases (#1856: two agents, peers-live-1856.test.ts; five agents,
 * peers-live-five-1856.test.ts) run only behind their capped proxy (Cal on PR 2366). Asked for live
 * without a usable key file, each must fail before it starts any daemon or agent: never fall back
 * to a signed-in Claude Code outside the proxy's call, output and cost limits. This runs each live
 * case in a child vitest with a stand-in `claude` that, if it were ever started, leaves a mark; no
 * key, no network and no spend.
 */
import { spawnSync } from "node:child_process";
import { chmodSync, existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, describe, expect, it } from "vitest";

const ROOT = resolve(fileURLToPath(new URL("../../..", import.meta.url)));
const SUITES = ["packages/cli/test/peers-live-1856.test.ts", "packages/cli/test/peers-live-five-1856.test.ts"] as const;
const REFUSED = "the live case runs only behind its capped proxy";

describe.runIf(process.platform === "linux")("the peer live case without its capped proxy (#1856)", () => {
  const dir = mkdtempSync(join(tmpdir(), "orrery-peers-live-guard-"));
  const mark = join(dir, "claude-started");
  const claude = join(dir, "claude");
  writeFileSync(claude, `#!/bin/sh\ntouch ${JSON.stringify(mark)}\nexit 1\n`);
  chmodSync(claude, 0o755);
  afterAll(() => rmSync(dir, { recursive: true, force: true }));

  const runLive = (suite: string, extra: Record<string, string>) => {
    const env: NodeJS.ProcessEnv = { ...process.env, ORRERY_PEERS_LIVE: "1", ORRERY_CLAUDE_SDK_CLAUDE: claude };
    delete env["ORRERY_PEERS_LIVE_KEY_FILE"];
    Object.assign(env, extra);
    // Point the run anywhere but a real provider, in case a regression reached it.
    env["ORRERY_PEERS_LIVE_UPSTREAM"] = "http://127.0.0.1:9";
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
    SUITES.flatMap((suite) =>
      (
        [
          ["no key file named", {}],
          ["a key file that does not exist", { ORRERY_PEERS_LIVE_KEY_FILE: join(dir, "missing") }],
          ["an empty key file", { ORRERY_PEERS_LIVE_KEY_FILE: join(dir, "empty") }],
        ] as const
      ).map(([what, extra]) => [suite, what, extra] as const),
    ),
  )("%s refuses with %s and starts no agent", { timeout: 150_000 }, (suite, _, extra: Record<string, string>) => {
    if (extra.ORRERY_PEERS_LIVE_KEY_FILE?.endsWith("empty")) writeFileSync(extra.ORRERY_PEERS_LIVE_KEY_FILE, "");
    const { status, out } = runLive(suite, extra);
    expect(status, out).not.toBe(0);
    expect(out).toContain(REFUSED);
    expect(existsSync(mark)).toBe(false);
  });
});
