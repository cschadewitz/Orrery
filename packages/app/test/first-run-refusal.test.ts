/** Setup's refusals reach the screen with their reason; raw failures never do. */
import type { IpcMainInvokeEvent } from "electron";
import { tmpdir } from "node:os";
import { expect, it } from "vitest";
import { installFirstRunIPC, refusalMessage } from "../src/main/first-run/ipc.js";
import { FirstRunOwnershipRefusal } from "../src/main/first-run/ownership.js";
import { FirstRunRefusal, failureCode, failureReason, stepFailure } from "../src/main/first-run/refusal.js";
import { FirstRunSetup } from "../src/main/first-run/setup.js";

it("passes setup's own refusals through and replaces anything else", () => {
  expect(refusalMessage(new FirstRunRefusal("The app workspace folder is not empty."))).toBe(
    "The app workspace folder is not empty.",
  );
  expect(refusalMessage(new FirstRunOwnershipRefusal())).toContain("Review same-boot recovery");
  const raw = refusalMessage(new Error("EACCES /home/someone/secret"));
  expect(raw).not.toContain("secret");
  expect(raw).toContain("Existing files were preserved.");
});

it("names operating system and Git failures by their code, never their text", () => {
  const git = Object.assign(new Error("fatal: not a git repository: /private/needle"), {
    code: 128,
    cmd: "git -c core.fsmonitor=false -C /private/needle rev-parse --show-toplevel",
  });
  expect(failureReason(git)).toContain("Git could not read the selected project folder");
  expect(failureReason(Object.assign(new Error("spawn git ENOENT"), { code: "ENOENT", cmd: "git -C x" }))).toContain(
    "Git was not found",
  );
  expect(failureReason(Object.assign(new Error("/private/needle"), { code: "EACCES" }))).toContain("permissions");
  const port = failureReason(Object.assign(new Error("listen EADDRINUSE 127.0.0.1:50001"), { code: "EADDRINUSE" }));
  expect(port).toContain("port that setup needs for this app workspace is in use by another program. Try again");
  expect(port).not.toMatch(/Git|permissions|50001/);
  expect(failureReason(new Error("anything"))).toBeUndefined();
  for (const error of [git, Object.assign(new Error("/private/needle"), { code: "EPERM" })])
    expect(failureReason(error)).not.toContain("needle");
});

async function route(held: boolean, captured: () => void = () => {}) {
  const handlers = new Map<string, (event: IpcMainInvokeEvent, input: unknown, epoch: number) => unknown>();
  const setup = new FirstRunSetup({
    home: tmpdir(),
    receiptPath: "/unused/receipt.json",
    choose: async () => {
      throw new FirstRunRefusal("The project and the app workspace overlap.");
    },
    current: () => false,
    prepareConnection: async () => {
      throw new Error("unused");
    },
  });
  installFirstRunIPC(setup, {
    ipc: { handle: (channel, listener) => void handlers.set(channel, listener) },
    ready: async () => {},
    held: () => held,
    capture: () => captured,
    connect: (check) => setup.connect(check),
  });
  return handlers.get("orrery:workspace.firstRun.choose")!({} as IpcMainInvokeEvent, undefined, 0);
}

it("shows the setup refusal's reason across IPC", async () => {
  expect(await route(false)).toMatchObject({
    ok: false,
    error: { message: "The project and the app workspace overlap." },
  });
});

it("says an update is being prepared instead of a generic refusal", async () => {
  expect(await route(true)).toMatchObject({ ok: false, error: { message: expect.stringContaining("app update") } });
});

it("says the window changed when the caller's capture no longer holds, without its raw text", async () => {
  const result = await route(false, () => {
    throw new Error("Project setup belongs to a previous window document");
  });
  expect(result).toMatchObject({ ok: false, error: { message: expect.stringContaining("Read setup again") } });
  expect(JSON.stringify(result)).not.toContain("previous window document");
});

it("names an uncurated failure's plain code, never its text (#1839)", () => {
  const native = Object.assign(new Error("Windows first-run unavailable C:\\Users\\needle"), {
    code: "FIRST_RUN_WINDOWS_UNAVAILABLE",
  });
  expect(failureReason(native)).toBeUndefined();
  expect(failureCode(native)).toBe("FIRST_RUN_WINDOWS_UNAVAILABLE");
  expect(failureCode(Object.assign(new Error("x"), { code: "EINVAL" }))).toBe("EINVAL");
  expect(failureCode(Object.assign(new Error("x"), { code: "C:\\needle" }))).toBeUndefined();
  expect(failureCode(Object.assign(new Error("x"), { code: 128 }))).toBeUndefined();
  expect(failureCode(new Error("x"))).toBeUndefined();
});

it("words an unexpected Bind failure for Bind across IPC: its code, no fresh-workspace advice (#1839)", async () => {
  const handlers = new Map<string, (event: IpcMainInvokeEvent, input: unknown, epoch: number) => unknown>();
  const setup = new FirstRunSetup({
    home: tmpdir(),
    receiptPath: "/unused/receipt.json",
    choose: async () => {
      throw new Error("unused");
    },
    current: () => false,
    prepareConnection: async () => {
      throw new Error("unused");
    },
  });
  const id = "33333333-3333-4333-8333-333333333333";
  // A review in progress whose boundary then fails with a native code no curated reason covers. Partial on purpose:
  // `bindConfiguration` checks the boundary before it reads the receipt, so `receipt` is never used here.
  (setup as unknown as { configReview: unknown }).configReview = {
    id,
    receipt: {},
    revision: "r",
    expires: Date.now() + 60_000,
    boundary: {
      check: () => {
        throw Object.assign(new Error("Windows first-run unavailable C:\\Users\\needle"), {
          code: "FIRST_RUN_WINDOWS_UNAVAILABLE",
        });
      },
    },
  };
  installFirstRunIPC(setup, {
    ipc: { handle: (channel, listener) => void handlers.set(channel, listener) },
    ready: async () => {},
    held: () => false,
    capture: () => () => {},
    connect: (check) => setup.connect(check),
  });
  const result = (await handlers.get("orrery:workspace.firstRun.bindConfiguration")!(
    {} as IpcMainInvokeEvent,
    id,
    0,
  )) as { ok: false; error: { message: string } };
  expect(result).toMatchObject({ ok: false });
  expect(result.error.message).toBe(
    "Binding the reviewed saved configuration did not complete (FIRST_RUN_WINDOWS_UNAVAILABLE). Existing files were preserved.",
  );
  expect(result.error.message).not.toContain("fresh empty workspace");
  expect(result.error.message).not.toContain("needle");
});

it("keeps initial creation's fresh-workspace advice, now with the failure's code (#1839)", async () => {
  const setup = new FirstRunSetup({
    home: tmpdir(),
    receiptPath: "/unused/receipt.json",
    choose: async () => {
      throw Object.assign(new Error("invalid /private/needle"), { code: "EINVAL" });
    },
    current: () => false,
    prepareConnection: async () => {
      throw new Error("unused");
    },
  });
  const message = refusalMessage(await setup.choose(() => {}).catch((error: unknown) => error));
  expect(message).toContain("could not verify the selected directories or write its new files (EINVAL).");
  expect(message).toContain("choose a fresh empty workspace");
  expect(message).not.toContain("needle");
});

it("names what failed in a reopen step without initial creation's advice, Git included (#1839)", () => {
  const bind = stepFailure("Binding the reviewed saved configuration");
  // Git exits nonzero: a numeric code, so the cause is named and no code is shown.
  const git = Object.assign(new Error("fatal: /private/needle"), {
    code: 128,
    cmd: "git -C /private/needle rev-parse",
  });
  expect(bind(git)).toBe(
    "Binding the reviewed saved configuration did not complete: Git could not read the selected project folder. Existing files were preserved.",
  );
  expect(bind(Object.assign(new Error("/private/needle"), { code: "ENOSPC" }))).toBe(
    "Binding the reviewed saved configuration did not complete: the app workspace drive is full (ENOSPC). Existing files were preserved.",
  );
  expect(bind(new Error("/private/needle"))).toBe(
    "Binding the reviewed saved configuration did not complete. Existing files were preserved.",
  );
  for (const error of [git, Object.assign(new Error("/private/needle"), { code: "EBUSY" })]) {
    const message = stepFailure("Reviewing the saved configuration")(error);
    expect(message).not.toContain("needle");
    expect(message).not.toMatch(/choose|fresh/i);
  }
});
