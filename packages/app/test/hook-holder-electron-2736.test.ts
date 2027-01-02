/**
 * Command hooks in the desktop app (#2736; docs/hooks.md "Containment"). The app's daemon runs on
 * the app's own Electron acting as Node, and the holder every route starts first is that same
 * binary. Started without `ELECTRON_RUN_AS_NODE` it opens as an app and exits, so on Linux every
 * command hook was refused. The other hook suites run on plain Node and cannot see that.
 *
 * Here the real hook runner, bundled, runs on the real Electron. It must find the routes plain Node
 * finds on this host, and run a hook in each of them, whose program gets nothing of the holder's
 * environment. Needs Electron's binary: where a hook host is set up (`ORRERY_HOOK_TEST_CONTAINMENT`,
 * hooks-acceptance.yml) it is required, elsewhere the case is skipped without it.
 */
import { execFile } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { createRequire } from "node:module";
import { build } from "esbuild";
import { afterAll, beforeAll, expect, it } from "vitest";
import {
  hookJobAddonPath,
  probeHookCgroup,
  probeHookJobObject,
  probeHookPidNamespace,
} from "../../agents/src/hook-runner/index.js";

/** Electron's binary when it is on disk. Requiring `electron` would download a missing one. */
function electronBinary(): string | undefined {
  const root = dirname(createRequire(import.meta.url).resolve("electron/package.json"));
  try {
    const path = join(root, "dist", readFileSync(join(root, "path.txt"), "utf8"));
    return existsSync(path) ? path : undefined;
  } catch {
    return undefined;
  }
}

const HOST = process.env.ORRERY_HOOK_TEST_CONTAINMENT;
const electron = electronBinary();
const fixture = (path: string) => fileURLToPath(new URL(path, import.meta.url));

let work: string;
beforeAll(() => {
  work = realpathSync(mkdtempSync(join(tmpdir(), "hook-electron-2736-")));
});
afterAll(() => rmSync(work, { recursive: true, force: true, maxRetries: 3 }));

it.skipIf(process.platform === "darwin" || (electron === undefined && HOST === undefined))(
  "a command hook runs on the desktop app's Electron in every route plain Node has here",
  async () => {
    if (electron === undefined) throw new Error("this hook host has no Electron binary");
    const probe = join(work, "probe.mjs");
    await build({
      entryPoints: [fixture("./fixtures/hook-electron-probe.ts")],
      outfile: probe,
      bundle: true,
      platform: "node",
      format: "esm",
      target: "node24",
      tsconfig: fixture("../../../tsconfig.json"),
      banner: {
        js: "import { createRequire as __createRequire } from 'node:module'; const require = __createRequire(import.meta.url);",
      },
      logLevel: "silent",
    });
    const addon = hookJobAddonPath();
    const { stdout } = await promisify(execFile)(
      electron,
      [
        probe,
        fixture("../../agents/test/fixtures/hook-runner/hook.mjs"),
        process.execPath,
        join(work, "seen.json"),
        fixture("../../core/test/fixtures/hooks/run.finished.json"),
        addon,
      ],
      { env: { ...process.env, ELECTRON_RUN_AS_NODE: "1", ORRERY_EXPERIMENTAL: "hooks" }, timeout: 60_000 },
    );
    const said = JSON.parse(stdout.trim().split("\n").at(-1)!) as {
      electron?: string;
      routes: { kind: string; completion: string; problem?: string; env?: string[]; end?: string[] }[];
    };
    expect(said.electron).toBeDefined();
    const here =
      process.platform === "win32" ? [probeHookJobObject(addon)] : [probeHookPidNamespace(), probeHookCgroup()];
    const routes = here.flatMap((route) => ("launch" in route ? [{ kind: route.kind, completion: route.best }] : []));
    // With what Windows answered at the end: a count that reached 0 leaves the hook's pipes as what was not seen closed.
    expect(
      said.routes.map(({ env: _env, end: _end, ...route }) => route),
      `the ends seen: ${JSON.stringify(said.routes.map(({ end }) => end))}`,
    ).toEqual(routes);
    if (HOST !== undefined && HOST !== "none") expect(routes.map(({ kind }) => kind)).toEqual(HOST.split(","));
    for (const route of said.routes) {
      expect(route.env).toBeDefined();
      expect(route.env).not.toContain("ELECTRON_RUN_AS_NODE");
    }
  },
  90_000,
);
