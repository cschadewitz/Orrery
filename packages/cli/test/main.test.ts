/** `orrery --help` is a request, not a mistake: it exits 0. A bare `orrery` is a mistake and exits 1. */
import { createRequire } from "node:module";
import { afterEach, describe, expect, it, vi } from "vitest";
import { OrreryError, type Logger } from "@orrery/core";
import { ORRERY_VERSION } from "../src/commands/index.js";
import { EXIT_GRACE_MS, exitWhenDone, installProcessErrorHandlers, main, printTo } from "../src/main.js";

function capture() {
  const out: string[] = [];
  const err: string[] = [];
  vi.spyOn(process.stdout, "write").mockImplementation((chunk) => (out.push(String(chunk)), true));
  vi.spyOn(process.stderr, "write").mockImplementation((chunk) => (err.push(String(chunk)), true));
  return { out, err };
}

afterEach(() => vi.restoreAllMocks());

describe("what a command prints", () => {
  const printed = (isTTY: boolean | undefined, text: string) => {
    const out: string[] = [];
    printTo(
      { ...(isTTY === undefined ? {} : { isTTY }), write: (chunk: unknown) => (out.push(String(chunk)), true) },
      text,
    );
    return out.join("");
  };
  // Clears the screen, renames the window, writes over the line, and turns what follows around.
  const hostile = "a\u001b[2Jb\u001b]0;t\u0007c\rd\u009be\u202ef\u007f";

  it("shows a terminal the control characters of somebody else's text, and does not send them", () => {
    expect(printed(true, hostile)).toBe("a\\u001b[2Jb\\u001b]0;t\\u0007c\\u000dd\\u009be\\u202ef\\u007f");
    const plain = "one\n\ttwo\r\nthree é 😀 👩‍🚀 שלום\u200f\n";
    expect(printed(true, plain)).toBe(plain);
  });

  it("keeps the meaning of JSON on a terminal", () => {
    const value = { text: hostile };
    const json = JSON.stringify(value, null, 2);
    expect(json).toContain("\u009b");
    expect(printed(true, json)).not.toContain("\u009b");
    expect(JSON.parse(printed(true, json))).toEqual(value);
  });

  it("leaves the text as it is for a file or another program", () => {
    for (const isTTY of [false, undefined]) expect(printed(isTTY, hostile)).toBe(hostile);
  });

  it("holds for a command's error too", async () => {
    const { err } = capture();
    const was = Object.getOwnPropertyDescriptor(process.stderr, "isTTY");
    Object.defineProperty(process.stderr, "isTTY", { value: true, configurable: true });
    try {
      expect(await main(["memory", "no\u001b[2Jpe", "--config", "/nowhere/orrery.config.yaml"])).toBe(1);
    } finally {
      if (was) Object.defineProperty(process.stderr, "isTTY", was);
      else delete (process.stderr as { isTTY?: boolean }).isTTY;
    }
    expect(err.join("")).toMatch(/^error/);
    expect(err.join("")).not.toContain("\u001b");
  });
});

describe("orrery --help", () => {
  it.each(["run", "demo", "plan"])("prints command-specific help for %s without opening a workspace", async (name) => {
    const { out } = capture();
    expect(await main([name, "--help"])).toBe(0);
    expect(out.join("")).toContain(`usage: orrery ${name}`);
    expect(out.join("")).not.toContain("\ncommands:");
    if (name === "plan") expect(out.join("")).toContain("decide <decisionKey>");
  });
  it.each([
    ["demo", "--kep"],
    ["run", "wf", "--vaar", "x=1"],
    ["demo", "--keep=false"],
  ])("rejects invalid flags %j", async (...args) => {
    const { err } = capture();
    expect(await main(args)).toBe(1);
    expect(err.join("")).toMatch(/option|argument/i);
  });
  it("prints usage to stdout and exits 0", async () => {
    const { out, err } = capture();
    expect(await main(["--help"])).toBe(0);
    expect(out.join("")).toMatch(/^orrery - /);
    expect(err.join("")).toBe("");
  });

  it("exits 0 with a command too", async () => {
    const { out } = capture();
    expect(await main(["runs", "--help"])).toBe(0);
    expect(out.join("")).toMatch(/usage: orrery/);
  });

  it("a bare `orrery` prints usage to stderr and exits 1", async () => {
    const { out, err } = capture();
    expect(await main([])).toBe(1);
    expect(out.join("")).toBe("");
    expect(err.join("")).toMatch(/usage: orrery/);
  });

  it("an unknown command exits 1", async () => {
    const { err } = capture();
    expect(await main(["nope"])).toBe(1);
    expect(err.join("")).toMatch(/unknown command 'nope'/);
  });
});

describe("orrery --version", () => {
  // The root manifest is the release version and the only source of it: the packages under
  // packages/ stay at 0.1.0 (docs/RELEASING.md), so reading one of those reported a number
  // no release ever carried (#229). `hello.orreryVersion` and the `orrery serve` banner are the
  // same constant, so pinning it here pins all three.
  const root = createRequire(import.meta.url)("../../../package.json") as { version: string };

  it("prints the root package.json version and exits 0", async () => {
    const { out, err } = capture();
    expect(await main(["--version"])).toBe(0);
    expect(out.join("")).toBe(`${root.version}\n`);
    expect(err.join("")).toBe("");
  });

  it("is the version the daemon hands out", () => {
    expect(ORRERY_VERSION).toBe(root.version);
  });
});

/**
 * #268: without these, Node's default for an unobserved rejection is to end the process -
 * which for `orrery serve` lapses every lease it holds over one run's failed append.
 */
describe("the process error handlers", () => {
  function fakeLogger(lines: { msg: string; fields?: Record<string, unknown> }[]): Logger {
    const logger: Logger = {
      log: () => {},
      debug: () => {},
      info: () => {},
      warn: () => {},
      error: (msg, fields) => void lines.push({ msg, ...(fields ? { fields } : {}) }),
      child: () => logger,
    };
    return logger;
  }

  function install(keepRunning: boolean): {
    lines: { msg: string; fields?: Record<string, unknown> }[];
    exits: number[];
    remove: () => void;
  } {
    // Vitest listens for both of these itself and would fail the file on the emits below, so
    // its listeners stand aside for the length of the assertion and go back afterwards.
    const before = { r: process.listeners("unhandledRejection"), u: process.listeners("uncaughtException") };
    process.removeAllListeners("unhandledRejection");
    process.removeAllListeners("uncaughtException");
    const lines: { msg: string; fields?: Record<string, unknown> }[] = [];
    const exits: number[] = [];
    installProcessErrorHandlers({ keepRunning, logger: fakeLogger(lines), exit: (c) => void exits.push(c) });
    return {
      lines,
      exits,
      remove: () => {
        process.removeAllListeners("unhandledRejection");
        process.removeAllListeners("uncaughtException");
        for (const l of before.r) process.on("unhandledRejection", l as never);
        for (const l of before.u) process.on("uncaughtException", l as never);
      },
    };
  }

  it("a plain command logs the described error and exits non-zero", () => {
    const h = install(false);
    try {
      process.emit("unhandledRejection", new OrreryError("STORE_WRITE", "no space left on device"), Promise.resolve());
      expect(h.lines).toHaveLength(1);
      expect(h.lines[0]!.msg).toBe("unhandled rejection");
      expect(h.lines[0]!.fields?.error).toMatchObject({ code: "STORE_WRITE", message: "no space left on device" });
      expect(h.exits).toEqual([1]);
    } finally {
      h.remove();
    }
  });

  it("the daemon logs and keeps serving", () => {
    const h = install(true);
    try {
      process.emit("uncaughtException", new Error("boom"));
      expect(h.lines[0]!.msg).toBe("uncaught exception");
      expect(h.lines[0]!.fields).toMatchObject({ serving: true });
      expect(h.exits).toEqual([]);
    } finally {
      h.remove();
    }
  });
});

// #2107: `process.exit` straight after a command could hang for good in Node's platform shutdown
// (a background compile waiting for a garbage collection the exiting main thread never runs), so
// a finished command exits on its own and is ended only if a handle still holds it open.
describe("ending a finished command", () => {
  const before = process.exitCode;
  afterEach(() => {
    vi.useRealTimers();
    process.exitCode = before;
  });

  it("sets the exit code and leaves the process to exit on its own", () => {
    vi.useFakeTimers();
    const exits: number[] = [];
    const set = vi.spyOn(globalThis, "setTimeout");
    exitWhenDone(3, EXIT_GRACE_MS, (code) => void exits.push(code));
    expect(process.exitCode).toBe(3);
    // The fallback timer does not itself hold the process open.
    const timer = set.mock.results[0]!.value as NodeJS.Timeout;
    expect(timer.hasRef()).toBe(false);
    vi.advanceTimersByTime(EXIT_GRACE_MS - 1);
    expect(exits).toEqual([]);
  });

  it("ends a process that something still holds open once the grace has passed", () => {
    vi.useFakeTimers();
    const exits: number[] = [];
    exitWhenDone(1, 500, (code) => void exits.push(code));
    vi.advanceTimersByTime(500);
    expect(exits).toEqual([1]);
  });
});
