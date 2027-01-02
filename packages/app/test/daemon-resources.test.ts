/**
 * The daemon's files in the packaged app, copied by electron-builder's own resource matchers from
 * `electron-builder.yml` (as workflow-starters.test.ts checks its starters). The daemon starts its
 * host-resources telemetry worker from `./native-io-worker.js` beside its own module, and that
 * worker is ESM, so the app must carry it and the `"type": "module"` manifest beside it; without
 * them every host reading is "source-failed". Source maps stay behind. A build that was given the
 * Rust daemon (#2519) carries the one for its own platform and architecture, and only that one.
 */
import { createRequire } from "node:module";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it } from "vitest";
import { nativeTarget } from "../scripts/native-target.js";

const appRoot = fileURLToPath(new URL("../", import.meta.url));
const scratch: string[] = [];
afterEach(() => {
  for (const path of scratch.splice(0)) rmSync(path, { recursive: true, force: true });
});

describe("which platform a program is for", () => {
  const program = (name: string, ...parts: [offset: number, bytes: number[]][]) => {
    const data = Buffer.alloc(256);
    for (const [offset, bytes] of parts) Buffer.from(bytes).copy(data, offset);
    const dir = mkdtempSync(join(tmpdir(), "orrery-native-target-"));
    scratch.push(dir);
    writeFileSync(join(dir, name), data);
    return join(dir, name);
  };
  const elf: [number, number[]] = [0, [0x7f, 0x45, 0x4c, 0x46, 2]];
  const pe: [number, number[]][] = [
    [0, [0x4d, 0x5a]],
    [0x3c, [0x80]],
    [0x80, [0x50, 0x45, 0, 0]],
  ];
  const mach: [number, number[]] = [0, [0xcf, 0xfa, 0xed, 0xfe]];

  it("is read from its header", () => {
    expect(nativeTarget(program("a", elf, [18, [0x3e]]))).toBe("linux-x64");
    expect(nativeTarget(program("b", elf, [18, [0xb7]]))).toBe("linux-arm64");
    expect(nativeTarget(program("c", ...pe, [0x84, [0x64, 0x86]]))).toBe("win32-x64");
    expect(nativeTarget(program("d", ...pe, [0x84, [0x64, 0xaa]]))).toBe("win32-arm64");
    expect(nativeTarget(program("e", mach, [4, [0x07, 0, 0, 1]]))).toBe("darwin-x64");
    expect(nativeTarget(program("f", mach, [4, [0x0c, 0, 0, 1]]))).toBe("darwin-arm64");
  });

  it("is refused for anything Orrery does not ship on", () => {
    expect(() => nativeTarget(program("script", [0, [0x23, 0x21]]))).toThrow(/not a program for a platform/);
    expect(() => nativeTarget(program("riscv", elf, [18, [0xf3]]))).toThrow(/not a program for a platform/);
  });
});

describe("the packaged daemon directory", () => {
  it.each([
    ["linux", "x64", ["orrery-daemon"]],
    ["win", "x64", ["orrery-daemon.exe"]],
    // No program was given for it, as for every release.
    ["linux", "arm64", []],
  ])("carries what the daemon needs on %s-%s, and no source maps", async (os, arch, rust) => {
    const appRequire = createRequire(join(appRoot, "package.json"));
    const builderRequire = createRequire(appRequire.resolve("electron-builder"));
    const libRequire = createRequire(builderRequire.resolve("app-builder-lib"));
    const { load } = libRequire("js-yaml") as { load: (text: string) => Record<string, unknown> };
    const { getFileMatchers, copyFiles } = libRequire("./fileMatcher.js") as {
      getFileMatchers: (...args: unknown[]) => { from: string; to: string }[];
      copyFiles: (...args: unknown[]) => Promise<void>;
    };
    const config = load(readFileSync(join(appRoot, "electron-builder.yml"), "utf8"));
    // A stand-in app root holding what scripts/build-daemon.js writes.
    const source = mkdtempSync(join(tmpdir(), "orrery-daemon-source-"));
    const resources = mkdtempSync(join(tmpdir(), "orrery-daemon-package-"));
    scratch.push(source, resources);
    const built = join(source, "dist", "daemon");
    mkdirSync(built, { recursive: true });
    for (const name of [
      "orrery-daemon.mjs",
      "orrery-daemon.mjs.map",
      "claude-pre-tool-hook.mjs",
      "native-io-worker.js",
      "package.json",
    ])
      writeFileSync(join(built, name), "x");
    // What `orrery demo` runs instead of a model (#2687), and a map that stays behind.
    mkdirSync(join(built, "scripted-agent"));
    for (const name of ["main.js", "main.js.map"]) writeFileSync(join(built, "scripted-agent", name), "x");
    for (const [target, name] of [
      ["linux-x64", "orrery-daemon"],
      ["win-x64", "orrery-daemon.exe"],
    ] as const) {
      mkdirSync(join(source, "dist/rust-daemon", target), { recursive: true });
      writeFileSync(join(source, "dist/rust-daemon", target, name), "x");
    }
    const matchers = getFileMatchers(config, "extraResources", resources, {
      defaultSrc: source,
      globalOutDir: join(source, "dist/release"),
      customBuildOptions: config.linux,
      macroExpander: (value: string) => value.replace("${os}", os).replace("${arch}", arch),
    }).filter((matcher) => matcher.to === join(resources, "daemon"));
    expect(matchers).toHaveLength(2);
    await copyFiles(matchers, undefined, false);
    expect(readdirSync(join(resources, "daemon")).sort()).toEqual(
      [
        "claude-pre-tool-hook.mjs",
        "native-io-worker.js",
        ...rust,
        "orrery-daemon.mjs",
        "package.json",
        "scripted-agent",
      ].sort(),
    );
    expect(readdirSync(join(resources, "daemon", "scripted-agent"))).toEqual(["main.js"]);
  });
});
