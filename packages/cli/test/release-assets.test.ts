import { mkdtemp, mkdir, realpath, rm, symlink } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, it, vi } from "vitest";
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

it("refuses a 0.8 config's placeholder and names the new one (#1824, #1813)", async () => {
  const old = "${ORCA_RELEASE}/workflows/**/*.yaml"; // rename-keep: the 0.8 config placeholder under test
  await expect(releaseAssets({ workflows: [old], templates: [] })).rejects.toMatchObject({
    code: "CONFIG_INVALID",
    message: expect.stringContaining("write ${ORRERY_RELEASE} instead"),
  });
  await expect(releaseAssets({ workflows: [], templates: [old] })).rejects.toMatchObject({ code: "CONFIG_INVALID" });
});

it("inserts an install directory literally (#1824)", async () => {
  const dir = await mkdtemp(join(tmpdir(), "orrery-assets-"));
  try {
    const release = join(dir, "srv $& $$ $' ${ORRERY_RELEASE}");
    await mkdir(release);
    vi.stubEnv("ORRERY_RELEASE", release);
    const real = await realpath(release);
    expect(await releaseAssets({ workflows: ["${ORRERY_RELEASE}/workflows/*.yaml"], templates: [] })).toEqual({
      workflows: [`${real}/workflows/*.yaml`],
      templates: [],
    });
  } finally {
    vi.unstubAllEnvs();
    await rm(dir, { recursive: true, force: true });
  }
});
