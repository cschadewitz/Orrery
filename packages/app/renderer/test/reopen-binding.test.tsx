// @vitest-environment happy-dom
/** #1192: a Config save keeps the first-run workspace reopenable, and a refused reopen says why on the first screen. */
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { readdirSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { FirstRunBridge, FirstRunStatus } from "../../src/first-run-contract.js";
import { FIRST_RUN_SAMPLE } from "../../src/first-run-sample.js";
import {
  bindSavedConfigurationForReopening,
  isWorkspaceConfig,
  keepReopenable,
  reopenRefusal,
  setReopenRefusal,
} from "../src/first-run/reopen-binding.js";
import { NoDaemonView, noDaemonReason, unreachedRemote } from "../src/first-run/no-daemon-view.js";
import { fakeBridge } from "./fake-bridge.js";

const UNBOUND = "The workspace's configuration was saved without being bound for reopening.";
const changed: FirstRunStatus = {
  state: "selection-required",
  reason: UNBOUND,
  changedConfiguration: { workspace: "/work/app" },
};
const saved = { revision: "sha256:saved", path: "/work/app/orrery.config.yaml" };

function bridge(status: FirstRunStatus, revision = saved.revision, overrides: Partial<FirstRunBridge> = {}) {
  const firstRun = {
    status: vi.fn<FirstRunBridge["status"]>(async () => ({ ok: true, result: status })),
    choose: vi.fn<FirstRunBridge["choose"]>(),
    prepare: vi.fn<FirstRunBridge["prepare"]>(),
    connect: vi.fn<FirstRunBridge["connect"]>(),
    reviewConfiguration: vi.fn<NonNullable<FirstRunBridge["reviewConfiguration"]>>(async () => ({
      ok: true,
      result: { state: "configuration-review", review: { id: "review-1", revision, agentCount: 1, checks: [] } },
    })),
    cancelConfigurationReview: vi.fn<NonNullable<FirstRunBridge["cancelConfigurationReview"]>>(async () => ({
      ok: true,
      result: status,
    })),
    bindConfiguration: vi.fn<NonNullable<FirstRunBridge["bindConfiguration"]>>(async () => ({
      ok: true,
      result: { state: "prepared", project: "/work/project", workspace: "/work/app", sample: FIRST_RUN_SAMPLE },
    })),
  } satisfies FirstRunBridge;
  return Object.assign(firstRun, overrides);
}

describe("keeping a save made outside Settings reopenable (#2197)", () => {
  afterEach(() => setReopenRefusal(undefined));

  it("binds it and has nothing to say", async () => {
    const firstRun = bridge(changed);
    expect(await keepReopenable(firstRun, saved)).toBeUndefined();
    expect(firstRun.bindConfiguration).toHaveBeenCalledWith("review-1");
  });

  it("says why it was not bound and what to do before quitting", async () => {
    const firstRun = bridge(changed, "sha256:other");
    expect(await keepReopenable(firstRun, saved)).toMatch(
      /^Saved, but not bound for reopening: The configuration file changed again after this save, so it was not bound\. Before quitting, open Settings/,
    );
    expect(firstRun.bindConfiguration).not.toHaveBeenCalled();
    // Held for the chrome's notice, and cleared by a later bind.
    expect(reopenRefusal()).toMatch(/^Saved, but not bound for reopening/);
    expect(await keepReopenable(bridge(changed), saved)).toBeUndefined();
    expect(reopenRefusal()).toBeUndefined();
  });

  it("is cleared by a Settings save that binds the same revision, not by another (#2197)", async () => {
    setReopenRefusal({ text: "refused", ...saved });
    expect(
      await bindSavedConfigurationForReopening(bridge(changed, "sha256:newer"), { ...saved, revision: "sha256:newer" }),
    ).toEqual({
      state: "bound",
    });
    expect(reopenRefusal()).toBe("refused");
    expect(await bindSavedConfigurationForReopening(bridge(changed), saved)).toEqual({ state: "bound" });
    expect(reopenRefusal()).toBeUndefined();
  });

  it("says so when setup does not answer", async () => {
    const firstRun = bridge(changed, saved.revision, {
      status: vi.fn<FirstRunBridge["status"]>(async () => {
        throw new Error("gone");
      }),
    });
    expect(await keepReopenable(firstRun, saved)).toContain("it is unknown whether this was bound");
  });
});

describe("binding a saved configuration for reopening", () => {
  it("reviews and binds exactly the revision Config saved", async () => {
    const firstRun = bridge(changed);
    expect(await bindSavedConfigurationForReopening(firstRun, saved)).toEqual({ state: "bound" });
    expect(firstRun.bindConfiguration).toHaveBeenCalledWith("review-1");
  });

  it("binds nothing for another workspace's configuration, a bound workspace or no setup bridge", async () => {
    const other = bridge(changed);
    expect(
      await bindSavedConfigurationForReopening(other, { ...saved, path: "/elsewhere/orrery.config.yaml" }),
    ).toBeUndefined();
    const prepared = bridge({ state: "prepared", project: "/p", workspace: "/work/app", sample: FIRST_RUN_SAMPLE });
    expect(await bindSavedConfigurationForReopening(prepared, saved)).toBeUndefined();
    const fresh = bridge({ state: "selection-required", reason: "Choose directories." });
    expect(await bindSavedConfigurationForReopening(fresh, saved)).toBeUndefined();
    expect(await bindSavedConfigurationForReopening(undefined, saved)).toBeUndefined();
    for (const b of [other, prepared, fresh]) {
      expect(b.reviewConfiguration).not.toHaveBeenCalled();
      expect(b.bindConfiguration).not.toHaveBeenCalled();
    }
  });

  it("refuses, and cancels the review, when the file changed again after the save", async () => {
    const firstRun = bridge(changed, "sha256:someone-else");
    expect(await bindSavedConfigurationForReopening(firstRun, saved)).toMatchObject({ state: "refused" });
    expect(firstRun.bindConfiguration).not.toHaveBeenCalled();
    expect(firstRun.cancelConfigurationReview).toHaveBeenCalledOnce();
  });

  it("reports an unanswered setup status as unknown rather than nothing to do", async () => {
    const firstRun = bridge(changed, saved.revision, {
      status: vi.fn(async () => ({ ok: false as const, error: { code: "UNAVAILABLE", message: "Setup is busy." } })),
    });
    expect(await bindSavedConfigurationForReopening(firstRun, saved)).toMatchObject({
      state: "refused",
      reason: expect.stringContaining("Setup is busy."),
    });
    expect(firstRun.bindConfiguration).not.toHaveBeenCalled();
  });

  it("passes main's refusal through", async () => {
    const firstRun = bridge(changed, saved.revision, {
      reviewConfiguration: vi.fn(async () => ({
        ok: false as const,
        error: { code: "FIRST_RUN_REFUSED", message: "The saved configuration is not the local first-run shape." },
      })),
    });
    expect(await bindSavedConfigurationForReopening(firstRun, saved)).toEqual({
      state: "refused",
      reason: "The saved configuration is not the local first-run shape.",
    });
  });

  it("matches the workspace's own file on either separator", () => {
    expect(isWorkspaceConfig("/work/app/orrery.config.yaml", "/work/app")).toBe(true);
    expect(isWorkspaceConfig("C:\\work\\app\\orrery.config.yaml", "C:\\work\\app")).toBe(true);
    expect(isWorkspaceConfig("/work/app/sub/orrery.config.yaml", "/work/app")).toBe(false);
  });

  it("matches the config of a workspace set up before the rename (#2192)", () => {
    const legacy = "orca.config.yaml"; // rename-keep: a 0.8 app workspace keeps its old config name
    expect(isWorkspaceConfig(`/work/app/${legacy}`, "/work/app")).toBe(true);
    expect(isWorkspaceConfig(`C:\\work\\app\\${legacy}`, "C:\\work\\app")).toBe(true);
    expect(isWorkspaceConfig(`/work/app/sub/${legacy}`, "/work/app")).toBe(false);
  });
});

describe("the first screen without a daemon", () => {
  afterEach(cleanup);

  it("says why the workspace did not reopen and opens Config instead of advising orrery serve", async () => {
    const fake = fakeBridge();
    Object.assign(fake.bridge, { firstRun: bridge(changed) });
    const restore = fake.install();
    const onOpenConfig = vi.fn();
    try {
      render(<NoDaemonView title="No daemon to ask" onRetry={() => undefined} onOpenConfig={onOpenConfig} />);
      expect(await screen.findByText("Workspace did not reopen")).toBeTruthy();
      expect(screen.getByText(UNBOUND)).toBeTruthy();
      expect(screen.queryByText(/orrery serve/)).toBeNull();
      fireEvent.click(screen.getByRole("button", { name: "Open Settings" }));
      expect(onOpenConfig).toHaveBeenCalledOnce();
    } finally {
      restore();
    }
  });

  it("keeps the command-line advice for a daemon named outside the app", () => {
    const fake = fakeBridge({ workspace: { path: "/srv/orrery", readOnly: false, source: "env" } });
    Object.assign(fake.bridge, { firstRun: bridge(changed) });
    const restore = fake.install();
    try {
      render(<NoDaemonView title="No daemon to ask" onRetry={() => undefined} />);
      expect(screen.getByText("Start one with orrery serve, then try again.")).toBeTruthy();
    } finally {
      restore();
    }
  });

  describe("set to a saved remote daemon (#2679)", () => {
    const at = { epoch: 1, url: "", source: "saved" as const, environmentOverride: false };
    const lab = { id: "lab", name: "Lab", destination: "casey@lab" };

    it("says which machine it cannot reach and why, and that it keeps trying", () => {
      const unreached = { ...lab, reason: "The SSH server could not be reached.", retrying: true as const };
      const fake = fakeBridge();
      const show = vi.fn();
      Object.assign(fake.bridge, {
        firstRun: bridge(changed),
        daemonConnection: { read: () => ({ ...at, unreached }), subscribe: () => () => undefined, show },
      });
      const restore = fake.install();
      try {
        render(<NoDaemonView title="No daemon to ask" onRetry={() => undefined} onOpenConfig={vi.fn()} />);
        expect(screen.getByText("Not connected to Lab")).toBeTruthy();
        expect(screen.getByText(/^casey@lab: The SSH server could not be reached\. Orrery keeps trying/)).toBeTruthy();
        expect(screen.queryByText(/Set up a project/)).toBeNull();
        fireEvent.click(screen.getByRole("button", { name: "Connect to a daemon…" }));
        expect(show).toHaveBeenCalledOnce();
      } finally {
        restore();
      }
    });

    it("says so for a saved URL and for a refused sign-in, and nothing for the app's own daemon", () => {
      expect(unreachedRemote({ ...at, unreached: { ...lab, reason: "Denied." } }, true)?.body).toBe(
        "casey@lab: Denied.",
      );
      expect(unreachedRemote({ ...at, url: "https://lab.example" }, true)?.body).toMatch(/lab\.example, which is not/);
      expect(unreachedRemote({ ...at, url: "x", profile: lab }, false)?.title).toBe("Not signed in to Lab");
      expect(unreachedRemote({ ...at, url: "http://127.0.0.1:1", source: "bundled" }, true)).toBeUndefined();
      expect(unreachedRemote(at, true)).toBeUndefined();
      expect(unreachedRemote(undefined, true)).toBeUndefined();
    });
  });

  it("names a next step in Settings for every setup state", () => {
    expect(noDaemonReason({ state: "selection-required", reason: "x" })).toMatch(/Settings/);
    expect(noDaemonReason(changed)).toBe(UNBOUND);
    expect(noDaemonReason({ state: "prepared", project: "/p", workspace: "/w", sample: FIRST_RUN_SAMPLE })).toMatch(
      /Connect selected local workspace/,
    );
    expect(noDaemonReason({ state: "recovery", recovery: { state: "ready", requestId: "r" } })).toMatch(/recovery/);
  });

  /* #1109 item 1: every surface's "no daemon" screen, not only Attention's, points a desktop
     user at Project setup. Only `NoDaemonView` keeps the command-line advice, for a daemon
     named outside the app. */
  it("leaves the orrery serve advice to NoDaemonView alone", () => {
    const root = join(dirname(fileURLToPath(import.meta.url)), "..", "src");
    const sources = readdirSync(root, { recursive: true, encoding: "utf8" }).filter((file) => file.endsWith(".tsx"));
    const advising = sources.filter((file) =>
      readFileSync(join(root, file), "utf8").includes("orrery serve, then try again"),
    );
    expect(advising).toEqual([join("first-run", "no-daemon-view.tsx")]);
  });
});
