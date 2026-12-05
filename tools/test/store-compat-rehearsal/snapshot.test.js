/** The rehearsal's byte manifests: complete, link-refusing, and a copy that only ever creates. */
import { chmod, mkdir, mkdtemp, readdir, readFile, rename, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, expect, it } from "vitest";
import { compareSnapshots, copyToNew, snapshotRoots, SnapshotRefusal } from "../../store-compat-rehearsal/snapshot.js";

const posix = process.platform !== "win32";
const bases = [];
afterEach(async () => {
  for (const base of bases.splice(0)) await rm(base, { recursive: true, force: true });
});
async function tree() {
  const base = await mkdtemp(join(tmpdir(), "orrery-rehearsal-snapshot-"));
  bases.push(base);
  const root = join(base, "workspace");
  await mkdir(join(root, ".orrery", "runs"), { recursive: true });
  await writeFile(join(root, "orrery.config.yaml"), "storeDir: .orrery\n");
  await writeFile(join(root, ".orrery", "runs", "run_a.jsonl"), '{"seq":0}\n');
  await writeFile(join(root, ".orrery", ".hidden-key"), Buffer.alloc(32, 7), { mode: 0o600 });
  return { base, root };
}

it("records every directory and file, hidden ones included, with size, digest and permission bits", async () => {
  const { root } = await tree();
  const manifest = await snapshotRoots({ workspace: root });
  const entries = manifest.roots.workspace.entries;
  expect(entries.map((entry) => entry.path)).toEqual([
    ".orrery",
    ".orrery/.hidden-key",
    ".orrery/runs",
    ".orrery/runs/run_a.jsonl",
    "orrery.config.yaml",
  ]);
  const key = entries.find((entry) => entry.path === ".orrery/.hidden-key");
  expect(key).toMatchObject({ kind: "file", size: 32 });
  expect(key.sha256).toMatch(/^[0-9a-f]{64}$/);
  if (posix) expect(key.mode).toBe(0o600);
});

it("refuses links, overlapping roots and relative roots rather than describing something else", async () => {
  const { base, root } = await tree();
  await expect(snapshotRoots({ workspace: "relative/path" })).rejects.toMatchObject({ code: "ROOT_INVALID" });
  await expect(snapshotRoots({ workspace: root, store: join(root, ".orrery") })).rejects.toMatchObject({
    code: "ROOT_OVERLAP",
  });
  if (posix) {
    await symlink(join(base, "elsewhere"), join(root, ".orrery", "link"));
    await expect(snapshotRoots({ workspace: root })).rejects.toMatchObject({ code: "LINK_REFUSED" });
  }
});

it("compares content, kind and permission bits but not physical identity", async () => {
  const { base, root } = await tree();
  const copy = join(base, "copy");
  const original = await copyToNew(root, copy);
  expect(compareSnapshots(original, await snapshotRoots({ tree: copy })).equal).toBe(true);
  await writeFile(join(copy, ".orrery", "runs", "run_a.jsonl"), '{"seq":0}\n{"seq":1}\n');
  await writeFile(join(copy, ".orrery", "runs", "run_b.jsonl"), '{"seq":0}\n');
  await rename(join(copy, "orrery.config.yaml"), join(base, "withheld.yaml"));
  if (posix) await chmod(join(copy, ".orrery", ".hidden-key"), 0o644);
  const result = compareSnapshots(original, await snapshotRoots({ tree: copy }));
  expect(result.equal).toBe(false);
  expect(result.added).toEqual(["tree:.orrery/runs/run_b.jsonl"]);
  expect(result.removed).toEqual(["tree:orrery.config.yaml"]);
  expect(result.changed).toContainEqual({ path: "tree:.orrery/runs/run_a.jsonl", fields: ["size", "sha256"] });
  if (posix) expect(result.changed).toContainEqual({ path: "tree:.orrery/.hidden-key", fields: ["mode"] });
});

it("copies only to a destination that does not exist and never touches the source", async () => {
  const { base, root } = await tree();
  const before = await snapshotRoots({ workspace: root });
  const existing = join(base, "existing");
  await mkdir(existing);
  await writeFile(join(existing, "keep"), "operator file");
  await expect(copyToNew(root, existing)).rejects.toBeInstanceOf(SnapshotRefusal);
  await expect(copyToNew(root, join(root, ".orrery", "inside"))).rejects.toMatchObject({ code: "ROOT_OVERLAP" });
  expect(await readdir(existing)).toEqual(["keep"]);
  expect(await readFile(join(existing, "keep"), "utf8")).toBe("operator file");
  expect(compareSnapshots(before, await snapshotRoots({ workspace: root })).equal).toBe(true);
});

it.skipIf(!posix)("refuses destination links and linked ancestors before writing any outside entry", async () => {
  const { base, root } = await tree();
  const outside = join(base, "outside");
  await mkdir(outside);
  await writeFile(join(outside, "sentinel"), "keep\n");
  const before = await snapshotRoots({ outside });
  await symlink(outside, join(base, "alias"));
  await symlink(join(outside, "missing"), join(base, "dangling"));
  for (const destination of [join(base, "alias", "new"), join(base, "alias"), join(base, "dangling")]) {
    await expect(copyToNew(root, destination)).rejects.toMatchObject({ code: "LINK_REFUSED" });
    expect(compareSnapshots(before, await snapshotRoots({ outside })).equal).toBe(true);
  }
});

it.skipIf(!posix)("refuses aliases back into the source before creating nested destinations", async () => {
  const { base, root } = await tree();
  const before = await snapshotRoots({ workspace: root });
  await symlink(root, join(base, "alias"));
  await expect(copyToNew(root, join(base, "alias", "nested"))).rejects.toMatchObject({ code: "LINK_REFUSED" });
  expect(compareSnapshots(before, await snapshotRoots({ workspace: root })).equal).toBe(true);
});
