import { mkdtemp, mkdir, realpath, rm, symlink } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, it, vi } from "vitest";
import { resetLegacyNameWarnings } from "@orrery/core";
import { releaseAssets } from "../src/bootstrap.js";
it("pins shipped assets to the same concrete release as code while preserving custom paths", async () => {
  const dir = await mkdtemp(join(tmpdir(), "orrery-assets-"));
  try {
    const old = join(dir, "old");
    const next = join(dir, "next");
    const current = join(dir, "current");
    await mkdir(old);
    await mkdir(next);
    await symlink(old, current, "junction");
    vi.stubEnv("ORRERY_RELEASE", current);
    const config = {
      workflows: ["${ORRERY_RELEASE}/workflows/*.yaml", "/custom/workflow.yaml"],
      templates: ["${ORRERY_RELEASE}/templates/*.md"],
    };
    const assets = await releaseAssets(config);
    await rm(current);
    await symlink(next, current, "junction");
    expect(assets.workflows).toEqual([`${await realpath(old)}/workflows/*.yaml`, "/custom/workflow.yaml"]);
    expect((await releaseAssets(config)).templates).toEqual([`${await realpath(next)}/templates/*.md`]);
  } finally {
    vi.unstubAllEnvs();
    await rm(dir, { recursive: true, force: true });
  }
});

// rename-keep-start: the 0.8 config placeholder under test (#1824)
it("reads a 0.8 config's ${ORCA_RELEASE} as ${ORRERY_RELEASE}, warning once (#1824)", async () => {
  const dir = await mkdtemp(join(tmpdir(), "orrery-assets-"));
  try {
    const release = join(dir, "v0.9.0");
    await mkdir(release);
    vi.stubEnv("ORRERY_RELEASE", release);
    resetLegacyNameWarnings();
    const warnings: string[] = [];
    const config = {
      workflows: ["${ORCA_RELEASE}/workflows/**/*.yaml", "/custom/workflow.yaml"],
      templates: ["${ORCA_RELEASE}/templates/**/*.md", "${ORRERY_RELEASE}/more/*.md"],
    };
    const assets = await releaseAssets(config, (message) => warnings.push(message));
    const real = await realpath(release);
    expect(assets).toEqual({
      workflows: [`${real}/workflows/**/*.yaml`, "/custom/workflow.yaml"],
      templates: [`${real}/templates/**/*.md`, `${real}/more/*.md`],
    });
    expect(warnings).toHaveLength(1);
    expect(warnings[0]).toMatch(/deprecated, write \$\{ORRERY_RELEASE\} instead \(read until 0\.10\)/);
    await releaseAssets(config, (message) => warnings.push(message));
    expect(warnings).toHaveLength(1);

    vi.stubEnv("ORRERY_RELEASE", "");
    await expect(releaseAssets(config, () => {})).rejects.toThrow(/concrete managed release/);
  } finally {
    vi.unstubAllEnvs();
    resetLegacyNameWarnings();
    await rm(dir, { recursive: true, force: true });
  }
});

it("inserts an install directory literally, for both spellings, in one pass (#1824)", async () => {
  const dir = await mkdtemp(join(tmpdir(), "orrery-assets-"));
  try {
    const release = join(dir, "srv $& $$ $' ${ORCA_RELEASE} ${ORRERY_RELEASE}");
    await mkdir(release);
    vi.stubEnv("ORRERY_RELEASE", release);
    const real = await realpath(release);
    const assets = await releaseAssets(
      { workflows: ["${ORCA_RELEASE}/workflows/*.yaml"], templates: ["${ORRERY_RELEASE}/templates/*.md"] },
      () => {},
    );
    expect(assets).toEqual({ workflows: [`${real}/workflows/*.yaml`], templates: [`${real}/templates/*.md`] });
  } finally {
    vi.unstubAllEnvs();
    resetLegacyNameWarnings();
    await rm(dir, { recursive: true, force: true });
  }
});
// rename-keep-end
