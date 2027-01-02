import { join } from "node:path";
import { EventEmitter } from "node:events";
import { describe, expect, it, vi } from "vitest";
import {
  BUNDLED_DAEMON_FILE,
  DaemonStartError,
  daemonStartReason,
  findBundledDaemon,
  startBundledDaemon,
  type BundledDaemonOptions,
  type DaemonExit,
  type SpawnDaemon,
} from "../src/main/daemon-process.js";

/**
 * A child process that never was: the signals it was sent, the output it produced, and an
 * `exit` a test fires when it wants one. Everything `daemon-process.ts` touches and nothing
 * else, so a test never needs a real daemon, a real port or a real wait.
 */
class FakeChild extends EventEmitter {
  readonly pid = 4242;
  readonly stdout = new EventEmitter();
  readonly stderr = new EventEmitter();
  readonly signals: string[] = [];
  exitCode: number | null = null;
  signalCode: NodeJS.Signals | null = null;

  kill(signal?: NodeJS.Signals): boolean {
    this.signals.push(signal ?? "SIGTERM");
    return true;
  }

  say(stream: "stdout" | "stderr", text: string): void {
    this[stream].emit("data", Buffer.from(text));
  }

  exit(code: number | null, signal: NodeJS.Signals | null = null): void {
    this.exitCode = code;
    this.signalCode = signal;
    this.emit("exit", code, signal);
  }
}

interface SpawnCall {
  command: string;
  args: readonly string[];
  cwd: string;
  env: NodeJS.ProcessEnv;
}

/** The seams, wired to a fake clock so the poll loop costs nothing and cannot flake. */
function harness(
  options: {
    ports?: number[];
    /** One entry per poll, in order; the last one repeats. `true` means "hello answered". */
    probes?: (boolean | ((child: FakeChild) => boolean))[];
  } = {},
) {
  const children: FakeChild[] = [];
  const calls: SpawnCall[] = [];
  const ports = [...(options.ports ?? [7001])];
  const probes = [...(options.probes ?? [true])];
  let clock = 0;

  const spawn: SpawnDaemon = (command, args, opts) => {
    calls.push({ command, args, cwd: opts.cwd, env: opts.env });
    const child = new FakeChild();
    children.push(child);
    return child as unknown as ReturnType<SpawnDaemon>;
  };

  const seams: Partial<BundledDaemonOptions> = {
    spawn,
    findPort: async () => ports.shift() ?? 7999,
    probe: async () => {
      const next = probes.length > 1 ? probes.shift()! : probes[0];
      return typeof next === "function" ? next(children[children.length - 1]!) : !!next;
    },
    sleep: async (ms) => {
      clock += ms;
    },
    now: () => clock,
  };

  return { children, calls, seams, clock: () => clock };
}

const start = (seams: Partial<BundledDaemonOptions>, extra: Partial<BundledDaemonOptions> = {}) =>
  startBundledDaemon({ entry: "/res/daemon/orrery-daemon.mjs", cwd: "/home/casey", ...seams, ...extra });

it("closed validation captures one uncertain child without retry or timeout escalation", async () => {
  const h = harness({ probes: [false] }),
    captured = vi.fn();
  await expect(
    start(h.seams, {
      closedUpdate: { attempt: "attempt", token: "one-use" },
      args: ["--read-only", "--no-resume"],
      attempts: 5,
      startTimeoutMs: 2,
      onChild: captured,
      env: {
        ORRERY_MANAGED_UPDATE_CONTROL: "ordinary-control",
        ORRERY_MANAGED_UPDATE_ADDON: "ordinary-addon",
        ORRERY_FIRST_RUN_LAUNCH: "old",
      },
    }),
  ).rejects.toBeInstanceOf(DaemonStartError);
  expect(h.calls).toHaveLength(1);
  expect(captured).toHaveBeenCalledWith(h.children[0]);
  expect(h.children[0]!.signals).toEqual([]);
  expect(h.calls[0]!.env).toMatchObject({
    ORRERY_UPDATE_ATTEMPT: "attempt",
    ORRERY_STOP_WITH_OWNER: undefined,
    ORRERY_UPDATE_LAUNCH: "one-use",
    ORRERY_MANAGED_UPDATE_CONTROL: undefined,
    ORRERY_MANAGED_UPDATE_ADDON: undefined,
    ORRERY_FIRST_RUN_LAUNCH: undefined,
  });
});

it("asks for the store's switch to SQLite only on the launch that asks, never inherited or on closed validation", async () => {
  const asked = harness();
  await start(asked.seams, { storeSwitch: { to: "sqlite", after: "a".repeat(64) }, env: {} });
  expect(asked.calls[0]!.env).toMatchObject({ ORRERY_STORE_SWITCH: `sqlite:${"a".repeat(64)}` });
  const back = harness();
  await start(back.seams, { storeSwitch: { to: "files", after: "a".repeat(64) }, env: {} });
  expect(back.calls[0]!.env).toMatchObject({ ORRERY_STORE_SWITCH: `files:${"a".repeat(64)}` });

  const inherited = harness();
  await start(inherited.seams, { env: { ORRERY_STORE_SWITCH: `sqlite:${"a".repeat(64)}` } });
  expect(inherited.calls[0]!.env.ORRERY_STORE_SWITCH).toBeUndefined();

  const closed = harness();
  await start(closed.seams, {
    closedUpdate: { attempt: "attempt", token: "one-use" },
    args: ["--read-only", "--no-resume"],
    storeSwitch: { to: "sqlite", after: "a".repeat(64) },
  });
  expect(closed.calls[0]!.env.ORRERY_STORE_SWITCH).toBeUndefined();
});

it("a closed validation stop sends one ordinary signal and never escalates", async () => {
  const h = harness();
  const daemon = await start(h.seams, {
    closedUpdate: { attempt: "attempt", token: "one-use" },
    args: ["--read-only", "--no-resume"],
  });
  expect(daemon.child).toBe(h.children[0]);
  await daemon.stop();
  expect(h.children[0]!.signals).toEqual(["SIGTERM"]);
});

it("closed validation refuses unsafe flags before spawn; ordinary children strip inherited update permits", async () => {
  const h = harness();
  await expect(
    start(h.seams, { closedUpdate: { attempt: "attempt", token: "one-use" }, args: ["--read-only"] }),
  ).rejects.toThrow("without resume");
  expect(h.calls).toHaveLength(0);
  await start(h.seams, { env: { ORRERY_UPDATE_ATTEMPT: "old", ORRERY_UPDATE_LAUNCH: "old" } });
  expect(h.calls[0]!.env).toMatchObject({ ORRERY_UPDATE_ATTEMPT: undefined, ORRERY_UPDATE_LAUNCH: undefined });
});

describe("findBundledDaemon", () => {
  const expected = join("/resources", "daemon", BUNDLED_DAEMON_FILE);
  const exists = (path: string) => path === expected;

  it("takes the first root that has one, and ignores roots that do not exist", () => {
    expect(findBundledDaemon(["/nope", "/resources", "/other"], exists)).toBe(expected);
  });

  it("skips an undefined root, because process.resourcesPath is undefined outside a package", () => {
    expect(findBundledDaemon([undefined, "/resources"], exists)).toBe(expected);
  });

  it("answers undefined when nothing is bundled, so the app falls back to a daemon already running", () => {
    expect(findBundledDaemon(["/nope", undefined], exists)).toBeUndefined();
  });
});

describe("starting the bundled daemon", () => {
  it.each(["spawn", "exit", "deadline"] as const)(
    "emits only the actual %s startup category, without private source data",
    async (boundary) => {
      const privateText = "/private/token-file secret=synthetic-do-not-export";
      const h = harness({
        probes: [
          boundary === "exit"
            ? (child) => {
                child.say("stderr", privateText);
                child.exit(1);
                return false;
              }
            : false,
        ],
      });
      if (boundary === "spawn")
        h.seams.spawn = () => {
          throw new Error(privateText);
        };
      const observer = vi.fn();
      await expect(
        start(h.seams, { attempts: 1, startTimeoutMs: 1, pollIntervalMs: 1, onStartupDiagnostic: observer }),
      ).rejects.toThrow();
      const expected =
        boundary === "spawn"
          ? "startup_spawn_failed"
          : boundary === "exit"
            ? "startup_exited_before_handshake"
            : "startup_handshake_timeout";
      expect(observer.mock.calls).toEqual([[expected]]);
    },
  );

  it("emits spawn failure once for asynchronous error followed by exit", async () => {
    const h = harness({
      probes: [
        (child) => {
          child.emit("error", new Error("synthetic private output"));
          child.exit(1);
          return false;
        },
      ],
    });
    const observer = vi.fn();
    await expect(start(h.seams, { attempts: 1, onStartupDiagnostic: observer })).rejects.toThrow();
    expect(observer.mock.calls).toEqual([["startup_spawn_failed"]]);
  });

  it("preserves successful startup and post-handshake exit without emitting startup failure", async () => {
    const h = harness();
    const observer = vi.fn();
    await start(h.seams, { onStartupDiagnostic: observer });
    h.children[0]!.exit(1);
    expect(observer).not.toHaveBeenCalled();
  });

  it("preserves rejection and retries when the optional observer throws", async () => {
    const h = harness({
      probes: [
        (child) => {
          child.exit(1);
          return false;
        },
        true,
      ],
    });
    const observer = vi.fn(() => {
      throw new Error("observer failed");
    });
    const daemon = await start(h.seams, { attempts: 2, onStartupDiagnostic: observer });
    expect(daemon.url).toBe("http://127.0.0.1:7999");
    expect(h.calls).toHaveLength(2);
    expect(observer).toHaveBeenCalledOnce();
  });

  it("serves on the port it was given and reports that URL", async () => {
    const h = harness({ ports: [7123] });
    const daemon = await start(h.seams);

    expect(daemon.url).toBe("http://127.0.0.1:7123");
    expect(daemon.pid).toBe(4242);
    expect(h.calls).toHaveLength(1);
    expect(h.calls[0]!.args).toEqual([
      "/res/daemon/orrery-daemon.mjs",
      "--cwd",
      "/home/casey",
      "serve",
      "--host",
      "127.0.0.1",
      "--port",
      "7123",
    ]);
  });

  it("runs the bundle under Electron-as-Node, from the workspace it serves", async () => {
    const h = harness();
    await start(h.seams, {
      execPath: "/Applications/Orrery.app/Contents/MacOS/Orrery",
      cwd: "/work",
      env: { PATH: "/bin" },
    });

    expect(h.calls[0]!.command).toBe("/Applications/Orrery.app/Contents/MacOS/Orrery");
    expect(h.calls[0]!.cwd).toBe("/work");
    expect(h.calls[0]!.env).toEqual({ PATH: "/bin", ELECTRON_RUN_AS_NODE: "1", ORRERY_STOP_WITH_OWNER: "1" });
  });

  it("appends extra arguments after `serve`, which is how a later flag such as --read-only gets there", async () => {
    const h = harness();
    await start(h.seams, { args: ["--read-only"], configPath: "/work/orrery.config.yaml" });

    const { args } = h.calls[0]!;
    expect(args.slice(0, 5)).toEqual([
      "/res/daemon/orrery-daemon.mjs",
      "--cwd",
      "/home/casey",
      "--config",
      "/work/orrery.config.yaml",
    ]);
    expect(args[args.length - 1]).toBe("--read-only");
    expect(args.indexOf("--read-only")).toBeGreaterThan(args.indexOf("serve"));
  });

  it("retries on a fresh port when a start fails, because a free port can be taken before the daemon binds it", async () => {
    const h = harness({
      ports: [7001, 7002],
      // First attempt: the daemon dies on the first poll. Second: it answers.
      probes: [
        (child) => {
          child.say("stderr", "listen EADDRINUSE: address already in use 127.0.0.1:7001\n");
          child.exit(1);
          return false;
        },
        true,
      ],
    });

    const daemon = await start(h.seams, { attempts: 2 });

    expect(daemon.url).toBe("http://127.0.0.1:7002");
    expect(h.calls).toHaveLength(2);
    expect(h.calls[0]!.args).toContain("7001");
    expect(h.calls[1]!.args).toContain("7002");
  });

  describe("a first-run start whose port another program took (#2760)", () => {
    const loses = (port: number) => (child: FakeChild) => {
      child.say("stderr", `error: listen EADDRINUSE: address already in use 127.0.0.1:${port}\nusage: orrery\n`);
      child.exit(1);
      return false;
    };
    const firstRun = (
      h: ReturnType<typeof harness>,
      renewFirstRun?: BundledDaemonOptions["renewFirstRun"],
      extra: Partial<BundledDaemonOptions> = {},
    ) => {
      // A first-run daemon is believed once it has named its credential file.
      const spawn: SpawnDaemon = (...args) => {
        const child = h.seams.spawn!(...args);
        queueMicrotask(() =>
          (child as unknown as FakeChild).say(
            "stdout",
            `authentication: token; local token file: ${join("/home/casey", "auth", "local-client.token")}\n`,
          ),
        );
        return child;
      };
      return start(h.seams, {
        spawn,
        env: {},
        firstRunToken: "one",
        ...(renewFirstRun && { renewFirstRun }),
        ...extra,
      });
    };

    it("tries the next port with a launch of its own, its store switch bound to the settled one", async () => {
      const h = harness({ ports: [7001, 7002], probes: [loses(7001), true] });
      const renew = vi.fn(() => ({ token: "two", after: "b".repeat(64) }));
      h.seams.storeSwitch = { to: "sqlite", after: "a".repeat(64) };
      expect((await firstRun(h, renew)).url).toBe("http://127.0.0.1:7002");
      expect(renew).toHaveBeenCalledExactlyOnceWith({ pid: 4242, exited: true });
      expect(h.calls.map((call) => [call.env.ORRERY_FIRST_RUN_LAUNCH, call.env.ORRERY_STORE_SWITCH])).toEqual([
        ["one", `sqlite:${"a".repeat(64)}`],
        ["two", `sqlite:${"b".repeat(64)}`],
      ]);
    });

    it.each([{}, { attempts: 1 }, { attempts: 9 }])(
      "gives up after three ports with %o, and tells of the first and the last",
      async (extra) => {
        const h = harness({ ports: [7001, 7002, 7003], probes: [loses(7001), loses(7002), loses(7003)] });
        const renew = vi.fn(() => ({ token: "next", after: "b".repeat(64) }));
        const failure = (await firstRun(h, renew, extra).catch((e: unknown) => e)) as DaemonStartError;
        expect(failure).toBeInstanceOf(DaemonStartError);
        expect(failure.message).toContain("127.0.0.1:7001");
        expect(failure.message).toContain("127.0.0.1:7003");
        expect(h.calls).toHaveLength(3);
        expect(renew).toHaveBeenCalledTimes(2);
      },
    );

    it.each([
      [
        "the port of the workspace's writer fence",
        "error: listen EADDRINUSE: address already in use 127.0.0.1:70011\n",
      ],
      ["another reason", "error [WORKFLOW_INVALID]: no\n"],
    ])("asks for no new launch when it ended for %s", async (_, said) => {
      const h = harness({
        probes: [
          (child) => {
            child.say("stderr", said);
            child.exit(1);
            return false;
          },
        ],
      });
      const renew = vi.fn(() => ({ token: "two", after: "b".repeat(64) }));
      await expect(firstRun(h, renew)).rejects.toThrow("exited with code 1");
      expect(renew).not.toHaveBeenCalled();
      expect(h.calls).toHaveLength(1);
    });

    it.each([{}, { attempts: 9 }])("never starts a launch again that was not renewed, with %o", async (extra) => {
      const ended = (said: string) => (child: FakeChild) => {
        child.say("stderr", said);
        child.exit(1);
        return false;
      };
      const taken = harness({ probes: [loses(7001)] });
      await expect(firstRun(taken, undefined, extra)).rejects.toThrow("EADDRINUSE");
      const refused = harness({ probes: [loses(7001)] });
      await expect(firstRun(refused, () => undefined, extra)).rejects.toThrow("EADDRINUSE");
      const silent = harness({ probes: [false] });
      await expect(firstRun(silent, undefined, extra)).rejects.toThrow("did not answer hello");
      const other = harness({ probes: [ended("error: no\n")] });
      await expect(firstRun(other, undefined, extra)).rejects.toThrow("error: no");
      for (const h of [taken, refused, silent, other]) expect(h.calls).toHaveLength(1);
      // Any other start still tries again.
      const ordinary = harness({ probes: [ended("error: no\n")] });
      await expect(start(ordinary.seams, extra)).rejects.toThrow("error: no");
      expect(ordinary.calls).toHaveLength(extra.attempts ?? 3);
    });

    it("asks for no new launch while its daemon may still live", async () => {
      const h = harness({ probes: [false] });
      const renew = vi.fn(() => ({ token: "two", after: "b".repeat(64) }));
      await expect(firstRun(h, renew)).rejects.toThrow("did not answer hello");
      expect(renew).not.toHaveBeenCalled();
    });
  });

  it("tells of the first failure too when a later attempt ends otherwise", async () => {
    const ends = (said: string) => (child: FakeChild) => {
      child.say("stderr", said);
      child.exit(1);
      return false;
    };
    const h = harness({ probes: [ends("error: the cause\n"), ends("error: what followed\n")] });
    const failure = await start(h.seams, { attempts: 2 }).catch((e: unknown) => e);
    expect((failure as DaemonStartError).message).toMatch(/the cause[^]*what followed/);
  });

  it("fails with what the daemon said when it exits before answering", async () => {
    const h = harness({
      probes: [
        (child) => {
          child.say("stderr", "error [CONFIG_INVALID]: orrery.config.yaml: workspace.repo is required\n");
          child.exit(1);
          return false;
        },
      ],
    });

    const failure = await start(h.seams, { attempts: 1 }).catch((e: unknown) => e);

    expect(failure).toBeInstanceOf(DaemonStartError);
    expect((failure as DaemonStartError).message).toContain("exited with code 1");
    expect((failure as DaemonStartError).output).toContain("workspace.repo is required");
  });

  it("reports what the daemon wrote last, though its exit is heard before its output is read", async () => {
    const h = harness({
      probes: [
        (child) => {
          child.exit(1);
          return false;
        },
      ],
    });
    // Any wait but the poll is the one for its output: the pipes deliver and close during it.
    h.seams.sleep = (ms) => {
      if (ms === 1) return Promise.resolve();
      const child = h.children[0]!;
      child.say("stderr", "error [WORKFLOW_INVALID]: workflow validation failed:\n  - fs1034: no agent\n");
      child.emit("close", 1, null);
      return new Promise<void>(() => {});
    };
    const failure = await start(h.seams, { attempts: 1, pollIntervalMs: 1 }).catch((e: unknown) => e);
    expect(daemonStartReason(failure)).toContain("A workflow is invalid: fs1034: no agent.");
  });

  it("still reports an exit when something keeps the daemon's pipes open", async () => {
    const h = harness({
      probes: [
        (child) => {
          child.say("stderr", "error [CONFIG_INVALID]: no");
          child.exit(1);
          return false;
        },
      ],
    });
    const failure = await start(h.seams, { attempts: 1, startTimeoutMs: 60_000 }).catch((e: unknown) => e);
    expect(daemonStartReason(failure)).toBe("It reported CONFIG_INVALID.");
    // One bounded wait for `close`, not the whole start timeout.
    expect(h.clock()).toBeLessThan(10_000);
  });

  it("gives up, and kills it, when it starts but never answers", async () => {
    const h = harness({ probes: [false] });

    const failure = await start(h.seams, { attempts: 1, startTimeoutMs: 1_000, pollIntervalMs: 250 }).catch(
      (e: unknown) => e,
    );

    expect(failure).toBeInstanceOf(DaemonStartError);
    expect((failure as DaemonStartError).message).toContain("did not answer hello");
    // Not left running: a daemon nobody can talk to still holds the port.
    expect(h.children[0]!.signals).toEqual(["SIGKILL"]);
  });

  it("reports a daemon that dies on its own, and does not report one it was asked to stop", async () => {
    const h = harness();
    const exits: DaemonExit[] = [];
    const daemon = await start(h.seams, { onExit: (e) => exits.push(e) });
    const child = h.children[0]!;

    child.say("stdout", "orrery daemon listening\n");
    child.exit(null, "SIGSEGV");
    expect(exits).toHaveLength(1);
    expect(exits[0]!.signal).toBe("SIGSEGV");
    expect(exits[0]!.output).toContain("orrery daemon listening");

    exits.length = 0;
    const second = await start(harness().seams, { onExit: (e) => exits.push(e) });
    await second.stop();
    expect(exits).toHaveLength(0);
    expect(daemon.url).toBe("http://127.0.0.1:7001");
  });

  it("forwards every line the daemon writes, once, without the newline", async () => {
    const h = harness();
    const lines: string[] = [];
    await start(h.seams, { onLog: (l) => lines.push(l) });

    h.children[0]!.say("stdout", "first\nsec");
    h.children[0]!.say("stderr", "ond\nthird\n");

    expect(lines).toEqual(["first", "second", "third"]);
  });
});

describe("stopping the bundled daemon", () => {
  it("asks with SIGTERM and returns once it is gone", async () => {
    const h = harness();
    const daemon = await start(h.seams);
    const child = h.children[0]!;

    const stopped = daemon.stop();
    expect(child.signals).toEqual(["SIGTERM"]);
    child.exit(0);
    await stopped;
    expect(child.signals).toEqual(["SIGTERM"]);
  });

  it("escalates to SIGKILL when SIGTERM is ignored, rather than holding the quit open", async () => {
    const h = harness();
    const daemon = await start(h.seams, { stopTimeoutMs: 2_000 });
    const child = h.children[0]!;

    // The fake clock means the two grace periods pass instantly; the child never exits.
    await daemon.stop();

    expect(child.signals).toEqual(["SIGTERM", "SIGKILL"]);
  });

  it("does nothing the second time, and nothing at all for a daemon that is already gone", async () => {
    const h = harness();
    const daemon = await start(h.seams);
    const child = h.children[0]!;

    child.exit(0);
    await daemon.stop();
    await daemon.stop();

    expect(child.signals).toEqual([]);
  });
});

describe("daemonStartReason (#1840)", () => {
  const output = (...lines: string[]) =>
    new DaemonStartError("the bundled daemon exited with code 1 before it answered hello", lines.join("\n"));
  it("quotes workflow validation problems and nothing else of the output", () => {
    const reason = daemonStartReason(
      new Error("wrapped", {
        cause: output(
          "some log line /home/person/secret",
          "error [WORKFLOW_INVALID]: workflow validation failed:",
          '  - fs1034: workflow(fs1034).nodes.write.agent: agent selector {"role":"builder"} cannot be resolved',
          "{",
          '  "problems": []',
        ),
      }),
    );
    expect(reason).toBe(
      'A workflow is invalid: fs1034: workflow(fs1034).nodes.write.agent: agent selector {"role":"builder"} cannot be resolved. Fix or remove that workflow file in the app workspace\'s workflows folder; `orrery validate`, run from the app workspace, lists every problem.',
    );
    expect(reason).not.toContain("/home/person");
  });
  it("caps the problems it lists and each problem's length", () => {
    const lines = Array.from({ length: 7 }, (_, i) => `  - wf${i}: ${"x".repeat(400)}`);
    const reason = daemonStartReason(output("error [WORKFLOW_INVALID]: workflow validation failed:", ...lines))!;
    expect(reason).toContain("(and 2 more)");
    expect(reason).not.toContain("wf5");
    expect(reason).not.toContain("x".repeat(240));
  });
  it("names any other code without its text, and nothing for uncoded or other failures", () => {
    expect(daemonStartReason(output("error [CONFIG_INVALID]: cannot read /home/person/orrery.config.yaml"))).toBe(
      "It reported CONFIG_INVALID.",
    );
    expect(daemonStartReason(output("error: First-run launch no longer authorized"))).toBeUndefined();
    expect(daemonStartReason(new Error("spawn failed"))).toBeUndefined();
  });
});
