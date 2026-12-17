/**
 * #1978: once `agent-ui` is experimental, a daemon names its warning in the log whenever it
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
  const dir = await mkdtemp(join(tmpdir(), "orrery-agent-ui-warning-"));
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
  return warnings.filter((w) => w.fields?.feature === "agent-ui");
}

it("names the agent-ui warning in the log when the configuration opts in", async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "");
  const warned = await start({ "agent-ui": true });
  expect(warned).toEqual([{ msg: featureWarning("agent-ui"), fields: { feature: "agent-ui" } }]);
  expect(warned[0]!.msg).toMatch(/Agent-designed views are experimental/);
});

it("names it too when the environment opts in, with no configuration entry", async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "agent-ui");
  expect(await start()).toEqual([{ msg: featureWarning("agent-ui"), fields: { feature: "agent-ui" } }]);
});

it("says nothing about agent-ui with the flag off", async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "");
  vi.stubEnv("ORRERY_INCUBATING", "agent-ui");
  expect(await start()).toEqual([]);
});
