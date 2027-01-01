/**
 * #1853: once `peer-collaboration` is experimental, a daemon names its warning in the log whenever
 * it starts with the flag on, by whichever path the owner opted in (`experimental:` in the
 * configuration, or `ORRERY_EXPERIMENTAL`), neither of which passes through the Settings review.
 * The incubating switch no longer turns it on. The Settings review's own warning and acceptance
 * gate are in `packages/app/renderer/test/configuration-studio-route.test.tsx`.
 */
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, expect, it, vi } from "vitest";
import { featureWarning, parseOrreryConfig, setProcessOptIns, silentLogger, type Logger } from "@orrery/core";
import { bootstrap } from "../src/bootstrap.js";

const dirs: string[] = [];
afterEach(async () => {
  vi.unstubAllEnvs();
  setProcessOptIns({});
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
  const dir = await mkdtemp(join(tmpdir(), "orrery-peer-collaboration-warning-"));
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
  return warnings.filter((w) => w.fields?.feature === "peer-collaboration");
}

const named = () => [{ msg: featureWarning("peer-collaboration"), fields: { feature: "peer-collaboration" } }];

it("names the peer-collaboration warning in the log when the configuration opts in", async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "");
  const warned = await start({ "peer-collaboration": true });
  expect(warned).toEqual(named());
  expect(warned[0]!.msg).toMatch(/^Peer collaboration is experimental\./);
});

it("names it too when the environment opts in, with no configuration entry", async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration");
  expect(await start()).toEqual(named());
});

it("says nothing about peer collaboration with the flag off, whatever the incubating switch says", async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "");
  vi.stubEnv("ORRERY_INCUBATING", "peer-collaboration");
  expect(await start()).toEqual([]);
});
