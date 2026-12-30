// `orrery serve` handing over to the Rust daemon (#2519), with a stand-in program for the daemon.
import { spawn, spawnSync } from "node:child_process";
import { chmodSync, existsSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join, resolve } from "node:path";
import { PassThrough } from "node:stream";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { commands, serveWithInstalledPluginRelease } from "../src/commands/index.js";
import { STOP_WITH_LAUNCHER_ENV } from "../src/launcher-watch.js";
import { main as run } from "../src/main.js";
import {
  DAEMON_BIN_ENV,
  DAEMON_HOST_ENV,
  DAEMON_IMPL_ENV,
  rustDaemonBinary,
  serveArguments,
} from "../src/rust-daemon.js";
import { readOrreryVersion } from "../src/version.js";

const repo = fileURLToPath(new URL("../../../", import.meta.url));
const main = join(repo, "packages/cli/src/main.ts");
let dir: string;
let program: string;

/** Says how it was started, then waits for SIGTERM, from the CLI too, and exits 7. */
const STAND_IN = `#!${process.execPath}
const { ${DAEMON_HOST_ENV}: host, ORRERY_UPDATE_ATTEMPT: attempt, ORRERY_STOP_WITH_LAUNCHER: launcher } = process.env;
const { ORRERY_OWNED_FS_ADDON: addon } = process.env;
const stop = () => { process.stdout.write("last words"); process.exitCode = 7; clearInterval(alive); };
for (const signal of ["SIGTERM", "SIGUSR2"]) process.once(signal, stop);
const alive = setInterval(() => {}, 1000);
console.error("line \\u2028 one");
console.log(JSON.stringify({ pid: process.pid, ppid: process.ppid, argv: process.argv.slice(2), host: JSON.parse(host), attempt, addon, launcher }));
`;

interface Started {
  pid: number;
  ppid: number;
  argv: string[];
  host: Record<string, unknown>;
  attempt?: string;
  addon?: string;
  launcher?: string;
}

beforeEach(() => {
  dir = realpathSync(mkdtempSync(join(tmpdir(), "orrery-rust-daemon-")));
  program = join(dir, "orrery-daemon.cjs");
  writeFileSync(program, STAND_IN);
  chmodSync(program, 0o755);
});
afterEach(() => {
  vi.unstubAllEnvs();
  rmSync(dir, { recursive: true, force: true });
});

const on = () => ({
  [DAEMON_IMPL_ENV]: "rust",
  [DAEMON_BIN_ENV]: program,
  ORRERY_INCUBATING: "rust-daemon",
});

describe("which daemon serves", () => {
  it("is this one unless another is asked for", () => {
    expect(rustDaemonBinary({})).toBeUndefined();
    expect(rustDaemonBinary({ [DAEMON_IMPL_ENV]: "node", [DAEMON_BIN_ENV]: program })).toBeUndefined();
    // The flag alone changes nothing: the incubating test run turns every flag on.
    expect(rustDaemonBinary({ ORRERY_INCUBATING: "all", [DAEMON_BIN_ENV]: program })).toBeUndefined();
    expect(rustDaemonBinary(on())).toBe(program);
  });

  it("is never this one in silence when the Rust one was asked for", () => {
    expect(() => rustDaemonBinary({ ...on(), ORRERY_INCUBATING: "" })).toThrow(
      "ORRERY_DAEMON_IMPL=rust needs the incubating 'rust-daemon' flag: set ORRERY_INCUBATING=rust-daemon",
    );
    expect(() => rustDaemonBinary({ ...on(), [DAEMON_IMPL_ENV]: "Rust" })).toThrow(/must be 'node' or 'rust'/);
    expect(() => rustDaemonBinary({ ...on(), [DAEMON_BIN_ENV]: "" })).toThrow(/needs ORRERY_DAEMON_BIN.*carries none/);
    expect(() => rustDaemonBinary({ ...on(), [DAEMON_BIN_ENV]: join(dir, "missing") })).toThrow(/cannot run .*missing/);
  });

  it.skipIf(process.platform === "win32")("refuses a program that cannot be executed", () => {
    chmodSync(program, 0o644);
    expect(() => rustDaemonBinary(on())).toThrow(/cannot run/);
  });
});

describe("the one-time values of a launcher", () => {
  const given = { ORRERY_UPDATE_ATTEMPT: "attempt-1", ORRERY_UPDATE_LAUNCH: "token-1" };
  /** With what the desktop app gives in every case, update or not. */
  const all = { ...given, ORRERY_OWNED_FS_ADDON: "/owned_fs.node" };
  /** What `start-env.ts` has kept once it has loaded in a process that was started like this. */
  async function keptBy(impl: string, ...args: string[]) {
    vi.resetModules();
    vi.stubEnv(DAEMON_IMPL_ENV, impl);
    for (const [name, value] of Object.entries(all)) vi.stubEnv(name, value);
    vi.stubEnv("ANTHROPIC_API_KEY", "not-one-of-them");
    const { argv } = process;
    process.argv = [argv[0]!, main, ...args];
    try {
      return await import("../src/start-env.js");
    } finally {
      process.argv = argv;
    }
  }

  it("are kept for the Rust daemon alone, nothing else of the environment with them, and once", async () => {
    const { takeOneTimeEnv } = await keptBy("rust", "--cwd", dir, "serve");
    expect(takeOneTimeEnv()).toEqual(all);
    expect(takeOneTimeEnv()).toEqual({});
  });

  it("are not kept by the TypeScript daemon, named or not, nor by any other command", async () => {
    for (const [impl, command] of [
      ["", "serve"],
      ["node", "serve"],
      ["rust", "runs"],
    ] as const)
      expect((await keptBy(impl, command)).takeOneTimeEnv()).toEqual({});
  });

  it("are dropped where the command line goes on by itself", async () => {
    const { takeOneTimeEnv } = await keptBy("rust", "serve");
    const { main } = await import("../src/main.js");
    vi.stubEnv(DAEMON_IMPL_ENV, "node");
    const err = vi.spyOn(process.stderr, "write").mockReturnValue(true);
    try {
      expect(await main(["validate", join(repo, "workflows/program.yaml")], { program: true })).toBe(1);
      // This process has them from `process.env`, as before: a launch for an update runs no other command.
      expect(err.mock.calls.join("")).toMatch(/Closed replacement bootstrap requires authenticated/);
    } finally {
      err.mockRestore();
    }
    expect(takeOneTimeEnv()).toEqual({});
  });

  it("are refused where another program calls 'serve', which an update never does", async () => {
    for (const [name, value] of Object.entries(on())) vi.stubEnv(name, value);
    const ctx = { cwd: dir, flags: {}, positionals: [], out: () => {}, err: () => {} };
    const reference = { root: "/pinned-root", manifestPath: "release.json", manifestSha256: "ab".repeat(32) };
    for (const name of [...Object.keys(given), "ORRERY_MANAGED_UPDATE_CONTROL", "ORRERY_MANAGED_UPDATE_ADDON"]) {
      vi.resetModules();
      vi.stubEnv(name, "one");
      const { commands, serveWithInstalledPluginRelease } = await import("../src/commands/index.js");
      vi.stubEnv(name, undefined);
      const refused = { code: "CONFIG_INVALID", message: expect.stringMatching(/not from inside another program/) };
      await expect(commands.serve!.run(ctx)).rejects.toMatchObject(refused);
      await expect(serveWithInstalledPluginRelease(ctx, reference)).rejects.toMatchObject(refused);
    }
  });
});

describe.skipIf(process.platform === "win32")("orrery serve", () => {
  /** Run the CLI's own entry, stop it once it has said how it was started, and return both. */
  async function serve(argv: string[], env: Record<string, string> = {}) {
    const child = spawn(process.execPath, ["--import", "tsx", main, ...argv], {
      cwd: repo,
      env: { PATH: process.env.PATH, HOME: dir, ...on(), ORRERY_UPDATE_ATTEMPT: "attempt-1", ...env },
      stdio: ["ignore", "pipe", "pipe"],
    });
    let out = "";
    let err = "";
    child.stderr.on("data", (chunk: Buffer) => (err += chunk.toString()));
    child.stdout.on("data", (chunk: Buffer) => {
      const before = out.includes("\n");
      out += chunk.toString();
      if (!before && out.startsWith("{") && out.includes("\n")) child.kill("SIGTERM");
    });
    const code = await new Promise((done) => child.once("close", (exit, signal) => done(exit ?? signal)));
    return { child, code, out, err };
  }

  it("becomes the Rust daemon: same process, arguments, environment, output and exit code", async () => {
    const argv = ["--cwd", dir, "serve", "--port", "0", "--allow-origin", "https://a.example", "--read-only"];
    const { child, code, out, err } = await serve(argv, { ORRERY_OWNED_FS_ADDON: "/owned_fs.node" });
    expect({ code, err }).toEqual({ code: 7, err: "line \u2028 one\n" });
    const [first, rest] = out.split("\n");
    const started = JSON.parse(first!) as Started;
    expect(rest).toBe("last words");
    expect(started.pid).toBe(child.pid);
    expect(started.argv).toEqual(argv);
    // One-time variables that other modules take out of the environment while they load.
    expect(started.attempt).toBe("attempt-1");
    expect(started.addon).toBe("/owned_fs.node");
    expect(started.launcher).toBeUndefined();
    expect(started.host).toEqual({
      node: process.execPath,
      nodeArgs: ["--import", "tsx"],
      cli: main,
      pluginHost: join(repo, "packages/cli/src/plugin-host.ts"),
      assets: resolve(repo),
      version: readOrreryVersion(),
    });
  });

  it("keeps the name the release tools know a running daemon by", async () => {
    // `ls` begins its complaint with the name it was started under.
    const { code, err } = await serve(["--cwd", dir, "serve"], { [DAEMON_BIN_ENV]: "/bin/ls" });
    expect(code).not.toBe(0);
    expect(err).toContain(`${basename(main)}: unrecognized option`);
  });

  // docker/server/entrypoint and tools/deploy/orrery-release.py hold a lock for the daemon's whole life.
  describe.skipIf(!existsSync("/proc/self/fdinfo") || !existsSync("/usr/bin/flock"))("under a launcher's lock", () => {
    /** `orrery serve` in the place of a launcher that has locked `dir`; `given` is how it passes the lock on. */
    const locked = (given: string) => {
      const serve = 'exec "$NODE" --import tsx "$ORRERY" --cwd "$HOME" serve';
      const script = `exec 9<"$HOME"; flock -n 9 || exit 75; ${given} ${serve}`;
      const env = { PATH: process.env.PATH, HOME: dir, NODE: process.execPath, ORRERY: main, ...on() };
      return spawn("sh", ["-c", script], { cwd: repo, env, stdio: ["ignore", "pipe", "pipe"] });
    };
    const isFree = () => spawnSync("flock", ["-n", dir, "true"]).status === 0;

    it("keeps the lock that it was given as standard input", async () => {
      const child = locked("exec 0<&9;");
      const ended = new Promise((done) => child.once("close", done));
      await new Promise((said) => child.stdout.once("data", said));
      expect(isFree()).toBe(false);
      child.kill("SIGTERM");
      expect(await ended).toBe(7);
      expect(isFree()).toBe(true);
    });

    it("does not start where the lock would be lost", async () => {
      const child = locked("");
      let err = "";
      child.stderr.on("data", (chunk: Buffer) => (err += chunk.toString()));
      expect(await new Promise((done) => child.once("close", done))).toBe(1);
      expect(err).toContain(`the Rust daemon would lose the lock that its launcher holds on ${dir}`);
    });
  });

  it("still answers for its own command line", async () => {
    for (const [name, value] of Object.entries(on())) vi.stubEnv(name, value);
    const out = vi.spyOn(process.stdout, "write").mockReturnValue(true);
    const err = vi.spyOn(process.stderr, "write").mockReturnValue(true);
    try {
      expect(await run(["serve", "--help"], { program: true })).toBe(0);
      expect(out.mock.calls.join("")).toMatch(/^usage: orrery serve /);
      expect(await run(["serve", "--no-such-flag"], { program: true })).toBe(1);
      expect(err.mock.calls.join("")).toMatch(/^error: Unknown option '--no-such-flag'/);
    } finally {
      out.mockRestore();
      err.mockRestore();
    }
  });
});

describe("the serve command called as a function", () => {
  it.skipIf(process.platform === "win32")(
    "runs the Rust daemon as a child until this process is told to stop",
    async () => {
      for (const [name, value] of Object.entries(on())) vi.stubEnv(name, value);
      const out: string[] = [];
      const err: string[] = [];
      const done = commands.serve!.run({
        cwd: dir,
        flags: { port: "0", "read-only": true, "allow-origin": ["https://a.example", "-b"], quiet: false },
        positionals: [],
        out: (line) => void out.push(line),
        err: (line) => void err.push(line),
      });
      await vi.waitFor(() => expect(out).toHaveLength(1), 10_000);
      process.emit("SIGTERM", "SIGTERM");
      expect(await done).toBe(7);
      const started = JSON.parse(out[0]!) as Started;
      expect(started.ppid).toBe(process.pid);
      // It ends with this process, but no launcher asked it to wait for the port of the one before it.
      expect(started.host).toMatchObject({ endsWith: process.pid });
      expect(started.launcher).toBeUndefined();
      expect(started.argv).toEqual([
        "--cwd",
        dir,
        "serve",
        "--port=0",
        "--read-only",
        "--allow-origin=https://a.example",
        "--allow-origin=-b",
      ]);
      expect(out[1]).toBe("last words");
      expect(err).toEqual(["line \u2028 one"]);
    },
  );

  it.skipIf(process.platform === "win32")(
    "hands a signal on to the Rust daemon, which may have had it too, as another one",
    async () => {
      writeFileSync(
        program,
        `#!${process.execPath}
const alive = setInterval(() => {}, 1000);
for (const signal of ["SIGINT", "SIGTERM", "SIGUSR2"]) process.on(signal, () => console.log(signal));
process.on("SIGCONT", () => clearInterval(alive));
console.log(process.pid);
`,
      );
      for (const [name, value] of Object.entries(on())) vi.stubEnv(name, value);
      const { platform: here } = process;
      for (const [platform, signal, heard] of [
        [here, "SIGINT", ["SIGUSR2"]],
        [here, "SIGTERM", ["SIGUSR2"]],
        // A Ctrl+C reaches every process of the console, and what one process sends another ends that at once.
        ["win32", "SIGINT", []],
      ] as const) {
        const before = process.listeners(signal);
        Object.defineProperty(process, "platform", { value: platform });
        const out: string[] = [];
        const print = (line: string) => void out.push(line);
        try {
          const done = commands.serve!.run({ cwd: dir, flags: {}, positionals: [], out: print, err: () => {} });
          await vi.waitFor(() => expect(out).toHaveLength(1), 10_000);
          process.emit(signal, signal);
          // A second one is not for the daemon: it ends this process, as it does with the daemon in it.
          expect(process.listeners(signal)).toEqual(before);
          await vi.waitFor(() => expect(out.slice(1)).toEqual(heard), 10_000);
          process.kill(Number(out[0]), "SIGCONT");
          expect(await done).toBe(0);
          expect(out.slice(1)).toEqual(heard);
        } finally {
          Object.defineProperty(process, "platform", { value: here });
        }
      }

      // One that has not begun to serve ends by it: of the signal that this process was told.
      writeFileSync(program, `#!${process.execPath}\nconsole.log("starting"); setInterval(() => {}, 1000);\n`);
      const out: string[] = [];
      const print = (line: string) => void out.push(line);
      const done = commands.serve!.run({ cwd: dir, flags: {}, positionals: [], out: print, err: () => {} });
      await vi.waitFor(() => expect(out).toHaveLength(1), 10_000);
      process.emit("SIGINT", "SIGINT");
      expect(await done).toBe(130);
    },
  );

  it.skipIf(process.platform === "win32")("ends the Rust daemon with a launcher that asks for that", async () => {
    for (const [name, value] of Object.entries(on())) vi.stubEnv(name, value);
    for (const platform of [process.platform, "win32"] as const) {
      const launcher = spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"], { stdio: "ignore" });
      vi.stubEnv(STOP_WITH_LAUNCHER_ENV, "1");
      const { ppid, platform: here } = process;
      Object.defineProperty(process, "ppid", { value: launcher.pid });
      Object.defineProperty(process, "platform", { value: platform });
      const out: string[] = [];
      const print = (line: string) => void out.push(line);
      try {
        const done = commands.serve!.run({ cwd: dir, flags: {}, positionals: [], out: print, err: () => {} });
        await vi.waitFor(() => expect(out).toHaveLength(1), 10_000);
        const started = JSON.parse(out[0]!) as Started;
        // It waits for the port of the daemon before it, and no program started from here inherits the request.
        expect(started.launcher).toBe("1");
        expect(process.env[STOP_WITH_LAUNCHER_ENV]).toBeUndefined();
        // Windows has no signal that leaves it time to close, so the daemon looks after the launcher itself.
        expect(started.host).toMatchObject({ endsWith: platform === "win32" ? launcher.pid : process.pid });
        launcher.kill("SIGKILL");
        if (platform === "win32") process.kill(started.pid, "SIGTERM");
        expect(await done).toBe(7);
        expect(out[1]).toBe("last words");
      } finally {
        launcher.kill("SIGKILL");
        Object.defineProperty(process, "ppid", { value: ppid });
        Object.defineProperty(process, "platform", { value: here });
      }
    }
  });

  it.skipIf(process.platform === "win32")(
    "gives an installed plugin release to the Rust daemon over standard input only",
    async () => {
      writeFileSync(
        program,
        `#!${process.execPath}
const { ${DAEMON_HOST_ENV}: host } = process.env;
let stdin = "";
process.stdin.on("data", (chunk) => (stdin += chunk));
process.stdin.on("end", () => console.log(JSON.stringify({ stdin, host: JSON.parse(host), argv: process.argv, env: process.env })));
`,
      );
      for (const [name, value] of Object.entries(on())) vi.stubEnv(name, value);
      // What a caller of `orrery serve` puts in the variable itself is never passed on.
      vi.stubEnv(DAEMON_HOST_ENV, JSON.stringify({ installedPluginRelease: "stdin" }));
      const reference = { root: "/pinned-root", manifestPath: "release.json", manifestSha256: "ab".repeat(32) };
      const out: string[] = [];
      const ctx = { cwd: dir, flags: {}, positionals: [], out: (line: string) => void out.push(line), err: () => {} };
      expect(await serveWithInstalledPluginRelease(ctx, reference)).toBe(0);
      expect(await commands.serve!.run(ctx)).toBe(0);
      const [trusted, ordinary] = out.map(
        (line) => JSON.parse(line) as { stdin: string; host: Record<string, unknown>; argv: string[]; env: object },
      );
      expect(trusted!.stdin).toBe(`${JSON.stringify(reference)}\n`);
      expect(trusted!.host.installedPluginRelease).toBe("stdin");
      expect(JSON.stringify([trusted!.argv, trusted!.env])).not.toContain("pinned-root");
      expect(ordinary!.stdin).toBe("");
      expect(ordinary!.host).not.toHaveProperty("installedPluginRelease");

      // A launcher learns of a failed start as it does from the daemon in its own process.
      writeFileSync(program, "#!/bin/sh\nexit 3\n");
      await expect(serveWithInstalledPluginRelease(ctx, reference)).rejects.toMatchObject({ code: "RUN_STATE" });
      expect(await commands.serve!.run(ctx)).toBe(3);
    },
  );

  it.skipIf(process.platform === "win32")(
    "gives the daemon that the desktop app asked for an input that ends with its own",
    async () => {
      writeFileSync(
        program,
        `#!${process.execPath}
console.log(process.env.ORRERY_STOP_WITH_OWNER);
process.stdin.resume().on("end", () => console.log("the app is gone"));
`,
      );
      for (const [name, value] of Object.entries(on())) vi.stubEnv(name, value);
      vi.stubEnv("ORRERY_STOP_WITH_OWNER", "1");
      const app = new PassThrough();
      const stdin = vi.spyOn(process, "stdin", "get").mockReturnValue(app as never);
      try {
        const out: string[] = [];
        const done = commands.serve!.run({
          cwd: dir,
          flags: {},
          positionals: [],
          out: (line) => void out.push(line),
          err: () => {},
        });
        await vi.waitFor(() => expect(out).toEqual(["1"]), 10_000);
        expect(process.env.ORRERY_STOP_WITH_OWNER).toBeUndefined();
        await new Promise((resolve) => setTimeout(resolve, 50));
        expect(out).toHaveLength(1);
        app.end();
        expect(await done).toBe(0);
        expect(out).toEqual(["1", "the app is gone"]);
      } finally {
        stdin.mockRestore();
      }
    },
  );

  it("names the config it was given", () => {
    expect(
      serveArguments({ cwd: "/w", configPath: "/w/o.yaml", flags: { config: "x", cwd: "y" }, positionals: [] }),
    ).toEqual(["--cwd", "/w", "--config", "/w/o.yaml", "serve"]);
  });
});
