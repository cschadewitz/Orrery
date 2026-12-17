/**
 * #1950: once `hooks` is experimental, a daemon names its warning in the log whenever it
 * starts with the flag on, by whichever path the owner opted in (`experimental:` in the
 * configuration, or `ORRERY_EXPERIMENTAL`), neither of which passes through the Settings review.
 * The Settings review's own warning and acceptance gate are in
 * `packages/app/renderer/test/configuration-studio-route.test.tsx`.
 */
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, expect, it, vi } from "vitest";
import { featureWarning, parseOrreryConfig, silentLogger, type Logger } from "@orrery/core";
import { bootstrap } from "../src/bootstrap.js";

const dirs: string[] = [];
afterEach(async () => {
  vi.unstubAllEnvs();
  await Promise.all(dirs.splice(0).map((dir) => rm(dir, { recursive: true, force: true })));
});

const tiny = `id: tiny
name: Tiny
start: s
nodes:
  s: { type: start }
  done: { type: end }
edges:
  - { from: s, to: done }
`;

async function start(experimental?: Record<string, boolean>) {
  const dir = await mkdtemp(join(tmpdir(), "orrery-hooks-warning-"));
  dirs.push(dir);
  await writeFile(join(dir, "flow.yaml"), tiny);
  const warnings: { msg: string; fields?: Record<string, unknown> }[] = [];
  const logger: Logger = {
    ...silentLogger,
    warn: (msg, fields) => warnings.push({ msg, ...(fields ? { fields } : {}) }),
    child: () => logger,
  };
  const config = parseOrreryConfig({
    workflows: ["flow.yaml"],
    templates: [],
    ...(experimental ? { experimental } : {}),
  });
  await bootstrap({ config, configDir: dir, logger });
  return warnings.filter((w) => w.fields?.feature === "hooks");
}

it("names the hooks warning in the log when the configuration opts in", async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "");
  const warned = await start({ hooks: true });
  expect(warned).toEqual([{ msg: featureWarning("hooks"), fields: { feature: "hooks" } }]);
  expect(warned[0]!.msg).toMatch(/^Hooks are experimental\./);
});

it("names it too when the environment opts in, with no configuration entry", async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
  expect(await start()).toEqual([{ msg: featureWarning("hooks"), fields: { feature: "hooks" } }]);
});

it("says nothing about hooks with the flag off", async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "");
  vi.stubEnv("ORRERY_INCUBATING", "hooks");
  expect(await start()).toEqual([]);
});
