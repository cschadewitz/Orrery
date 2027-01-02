/**
 * What a power cut may not take back. A file that is written beside another and renamed over it can come up
 * empty, or as it was before, unless its text was flushed before the rename and its folder after it. For a
 * login that was revoked, or a permission rule, the old file means that the decision is undone.
 */
import { existsSync, fsyncSync, readdirSync, readFileSync, writeFileSync, type PathLike } from "node:fs";
import { mkdtemp, open, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { replacePermissionPolicyFile } from "@orrery/agents";
import { CredentialStore, writePrivateFile } from "../src/auth/credentials.js";
import { ConfigModel } from "../src/config-model.js";
import { atomicSource } from "../src/template-authoring.js";

/** The paths that were flushed, each with what stood at the file's own path at that moment. */
const { flushed, state } = vi.hoisted(() => ({
  flushed: [] as { path: string; text: string | undefined; published: string | undefined }[],
  state: { file: "", failFolder: undefined as string | undefined },
}));
const names = vi.hoisted(() => new Map<number, string>());

vi.mock("node:fs", async (original) => {
  const real = await original<typeof import("node:fs")>();
  return {
    ...real,
    openSync: (path: PathLike, ...rest: [never]) => {
      const fd = real.openSync(path, ...rest);
      names.set(fd, String(path));
      return fd;
    },
    writeFileSync: (path: PathLike, text: string, options?: { flush?: boolean }) => {
      real.writeFileSync(path, text, options);
      if (options?.flush) note(real, String(path));
    },
    fsyncSync: vi.fn((fd: number) => {
      note(real, names.get(fd)!);
      real.fsyncSync(fd);
    }),
  };
});
vi.mock("node:fs/promises", async (original) => {
  const real = await original<typeof import("node:fs/promises")>();
  const fs = await vi.importActual<typeof import("node:fs")>("node:fs");
  return {
    ...real,
    open: vi.fn(async (path: PathLike, ...rest: [never]) => {
      const handle = await real.open(path, ...rest);
      const sync = handle.sync.bind(handle);
      handle.sync = async () => {
        note(fs, String(path));
        await sync();
      };
      return handle;
    }),
  };
});
function note(fs: typeof import("node:fs"), path: string): void {
  const text = (at: string) =>
    fs.existsSync(at) && fs.statSync(at).isFile() ? fs.readFileSync(at, "utf8") : undefined;
  // The locks and the store's own files have tests of their own.
  if (!path.startsWith(state.file) && !state.file.startsWith(`${path}/`)) return;
  if (path.includes(".lock")) return;
  flushed.push({ path, text: text(path), published: text(state.file) });
  if (state.failFolder && !path.endsWith(".tmp"))
    throw Object.assign(new Error(`${state.failFolder}: fsync`), { code: state.failFolder });
}

const dirs: string[] = [];
afterEach(async () => {
  flushed.length = 0;
  state.failFolder = undefined;
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});

const writers: [name: string, file: string, write: (file: string, text: string) => Promise<unknown>, text: string][] = [
  ["a credential file", "credentials.json", async (file, text) => writePrivateFile(file, text), '{"version":1}\n'],
  [
    "the permission rules",
    "orrery.permissions.json",
    (file) =>
      replacePermissionPolicyFile(file, { version: 1, agents: { a: { rules: [{ match: {}, decision: "deny" }] } } }),
    '{\n  "version": 1,\n  "agents": {\n    "a": {\n      "rules": [\n        {\n          "match": {},\n          "decision": "deny"\n        }\n      ]\n    }\n  }\n}\n',
  ],
  [
    "the configuration",
    "orrery.config.yaml",
    async (file, text) => {
      const config = new ConfigModel({ configDir: dirname(file) });
      const { revision } = (await config.get()).config;
      await config.set({ document: "config", text, expectedRevision: revision });
    },
    "version: 1\n",
  ],
  ["a template or a workflow", "a.md", (file, text) => atomicSource(file, text, !existsSync(file)), "new\n"],
];

describe.skipIf(process.platform === "win32").each(writers)("%s", (_, name, write, text) => {
  async function folder(before?: string) {
    const dir = await mkdtemp(join(tmpdir(), "orrery-power-cut-"));
    dirs.push(dir);
    const file = join(dir, name);
    if (before !== undefined) writeFileSync(file, before);
    state.file = file;
    return { dir, file };
  }

  it.each([
    ["for the first time", undefined],
    ["over an older one", "{}\n"],
  ])("is on the disk before it gets its name, and its name before it counts as saved, %s", async (_when, before) => {
    const { dir, file } = await folder(before);
    await write(file, text);
    expect(readFileSync(file, "utf8")).toBe(text);
    const [first, second, ...more] = flushed;
    expect(first).toEqual({ path: expect.stringMatching(/\.tmp$/) as string, text, published: before });
    expect(second).toEqual({ path: dir, text: undefined, published: text });
    expect(more).toEqual([]);
    expect(readdirSync(dir)).toEqual([name]);
  });

  it("is saved where a folder can't be flushed, and says so when the disk fails", async () => {
    const { file } = await folder();
    state.failFolder = "EINVAL";
    await write(file, text);
    expect(readFileSync(file, "utf8")).toBe(text);
    const again = await folder();
    state.failFolder = "EIO";
    await expect(Promise.resolve(write(again.file, text))).rejects.toThrow("EIO");
  });
});

describe("a credential file that is damaged", () => {
  it("is named in the refusal to start, with what to do", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-power-cut-"));
    dirs.push(dir);
    const file = join(dir, "credentials.json");
    writeFileSync(file, "");
    expect(() => new CredentialStore({ file })).toThrow(
      `the credentials file ${file} is not valid: Unexpected end of JSON input. Put a good copy of it back.`,
    );
  });
});

// The two mocks above are only as good as the modules that use them.
it("watches the calls that flush", () => {
  expect(vi.isMockFunction(fsyncSync)).toBe(true);
  expect(vi.isMockFunction(open)).toBe(true);
});
