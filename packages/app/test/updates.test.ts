import { describe, expect, it, vi } from "vitest";
import {
  PREPARE_GO_BACK_MS,
  Updates,
  UpdatePreflightRefusal,
  type UpdateGuards,
  type UpdateDriver,
} from "../src/main/updates.js";
import { isUpdateAction, prepareDrafts } from "../src/main/update-ipc.js";
function rig() {
  const order: string[] = [];
  const driver: UpdateDriver = {
    check: vi.fn(() => Promise.resolve("0.6.1")),
    download: vi.fn((progress) => {
      progress(42);
      return Promise.resolve();
    }),
    install: vi.fn(() => {
      order.push("install");
      return Promise.resolve("launched" as const);
    }),
  };
  const guards: UpdateGuards = {
    prepareDrafts: vi.fn(() => {
      order.push("drafts");
      return Promise.resolve();
    }),
    prepareDaemon: vi.fn(() => {
      order.push("admission");
      return Promise.resolve();
    }),
    stopDaemon: vi.fn(() => {
      order.push("stop");
      return Promise.resolve();
    }),
    resume: vi.fn(() => Promise.resolve()),
    releaseDrafts: vi.fn(),
  };
  const changed = vi.fn();
  return { driver, guards, order, changed, updates: new Updates(driver, "0.6.0", guards, changed) };
}
describe("manual updates", () => {
  it("hands the store off after the exact stop and before the installer, and never blocks on it (#897)", async () => {
    const r = rig();
    r.guards.handOff = vi.fn((_token: string, from: string, to: string) => {
      r.order.push(`handoff ${from}->${to}`);
      return Promise.resolve();
    });
    await r.updates.act("check");
    await r.updates.act("download");
    await r.updates.act("restart");
    expect(r.order).toEqual(["drafts", "admission", "stop", "handoff 0.6.0->0.6.1", "install"]);
    const failing = rig();
    failing.guards.handOff = vi.fn(() => Promise.reject(new Error("not a first-run workspace")));
    await failing.updates.act("check");
    await failing.updates.act("download");
    await failing.updates.act("restart");
    expect(failing.order).toEqual(["drafts", "admission", "stop", "install"]);
    expect(failing.guards.resume).not.toHaveBeenCalled();
  });
  it("prepares the go-back after the handoff and before the installer, and never blocks on it (#995)", async () => {
    const r = rig();
    r.guards.handOff = vi.fn(() => {
      r.order.push("handoff");
      return Promise.resolve();
    });
    r.guards.prepareGoBack = vi.fn((_token: string, from: string, to: string) => {
      r.order.push(`go-back ${from}->${to}`);
      return Promise.resolve(undefined);
    });
    await r.updates.act("check");
    await r.updates.act("download");
    await r.updates.act("restart");
    expect(r.order).toEqual(["drafts", "admission", "stop", "handoff", "go-back 0.6.0->0.6.1", "install"]);
    const failing = rig();
    failing.guards.prepareGoBack = vi.fn(() => Promise.reject(new Error("no known-good provenance")));
    await failing.updates.act("check");
    await failing.updates.act("download");
    await failing.updates.act("restart");
    expect(failing.order).toEqual(["drafts", "admission", "stop", "install"]);
    expect(failing.guards.resume).not.toHaveBeenCalled();
  });
  it("installs without a go-back when preparation hangs, and tells it to stop (#995)", async () => {
    vi.useFakeTimers();
    try {
      const r = rig();
      let seen: AbortSignal | undefined;
      r.guards.prepareGoBack = vi.fn((_token: string, _from: string, _to: string, signal: AbortSignal) => {
        seen = signal;
        r.order.push("go-back");
        return new Promise<string | undefined>(() => undefined); // never settles
      });
      await r.updates.act("check");
      await r.updates.act("download");
      const restart = r.updates.act("restart");
      await vi.advanceTimersByTimeAsync(PREPARE_GO_BACK_MS - 1);
      expect(r.order).toEqual(["drafts", "admission", "stop", "go-back"]);
      expect(seen?.aborted).toBe(false);
      await vi.advanceTimersByTimeAsync(1);
      await restart;
      expect(r.order).toEqual(["drafts", "admission", "stop", "go-back", "install"]);
      expect(seen?.aborted).toBe(true);
      expect(r.guards.resume).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });
  it("hands the launch the record id only when preparation won the race against the deadline (#995)", async () => {
    vi.useFakeTimers();
    try {
      const record = "0b6f8a54-6d3e-4f0a-9c2b-7e1d5a3c9f10";
      // On time: the id reaches the installer launch.
      const onTime = rig();
      onTime.guards.prepareGoBack = vi.fn(async () => record);
      await onTime.updates.act("check");
      await onTime.updates.act("download");
      await onTime.updates.act("restart");
      expect(onTime.driver.install).toHaveBeenCalledExactlyOnceWith({ goBackRecordId: record });
      // Published after the deadline: the launch never names it, though the guard resolves with it.
      const late = rig();
      let finish!: (id: string) => void;
      late.guards.prepareGoBack = vi.fn(() => new Promise<string>((resolve) => (finish = resolve)));
      await late.updates.act("check");
      await late.updates.act("download");
      const restart = late.updates.act("restart");
      await vi.advanceTimersByTimeAsync(PREPARE_GO_BACK_MS);
      await restart;
      finish(record);
      await vi.advanceTimersByTimeAsync(0);
      expect(late.driver.install).toHaveBeenCalledExactlyOnceWith(undefined);
      // A preparation that skipped (no record) names nothing either.
      const skipped = rig();
      skipped.guards.prepareGoBack = vi.fn(async () => undefined);
      await skipped.updates.act("check");
      await skipped.updates.act("download");
      await skipped.updates.act("restart", { relaunch: false });
      expect(skipped.driver.install).toHaveBeenCalledExactlyOnceWith({ relaunch: false });
    } finally {
      vi.useRealTimers();
    }
  });
  it("does not download on check or install on download; stops only after guards", async () => {
    const r = rig();
    await r.updates.act("restart");
    expect(r.driver.install).not.toHaveBeenCalled();
    expect((await r.updates.act("check")).phase).toBe("available");
    expect(r.driver.download).not.toHaveBeenCalled();
    expect((await r.updates.act("download")).phase).toBe("ready");
    expect(r.changed).toHaveBeenCalledWith(expect.objectContaining({ percent: 42 }));
    expect(r.driver.install).not.toHaveBeenCalled();
    await r.updates.act("restart");
    expect(r.order).toEqual(["drafts", "admission", "stop", "install"]);
  });
  it("serializes duplicate checks and hides feed credentials on failure, then retries", async () => {
    const r = rig();
    let reject!: (error: Error) => void;
    r.driver.check = vi.fn(
      () =>
        new Promise<string | undefined>((_resolve, fail) => {
          reject = fail;
        }),
    );
    const first = r.updates.act("check");
    await r.updates.act("check");
    expect(r.driver.check).toHaveBeenCalledTimes(1);
    reject(new Error("Authorization: secret"));
    expect((await first).phase).toBe("error");
    expect(JSON.stringify(r.updates.state)).not.toContain("secret");
    r.driver.check = () => Promise.resolve(undefined);
    expect((await r.updates.act("check")).phase).toBe("current");
  });
  it.each(["prepareDrafts", "prepareDaemon", "stopDaemon"] as const)(
    "refuses restart on %s failure and keeps the download",
    async (guard) => {
      const r = rig();
      await r.updates.act("check");
      await r.updates.act("download");
      r.guards[guard] = vi.fn(() => Promise.reject(new Error("busy")));
      expect((await r.updates.act("restart")).phase).toBe("ready");
      expect(r.driver.install).not.toHaveBeenCalled();
      expect(r.guards.releaseDrafts).toHaveBeenCalledOnce();
      expect(r.guards.resume).toHaveBeenCalledTimes(guard === "prepareDrafts" ? 0 : 1);
    },
  );
  it("recovers download and installer failures", async () => {
    const r = rig();
    await r.updates.act("check");
    r.driver.download = () => Promise.reject(new Error("offline"));
    expect((await r.updates.act("download")).phase).toBe("error");
    r.driver.download = () => Promise.resolve();
    await r.updates.act("check");
    await r.updates.act("download");
    r.driver.install = () => Promise.resolve("not-launched");
    expect((await r.updates.act("restart")).phase).toBe("ready");
    expect(r.guards.releaseDrafts).toHaveBeenCalled();
  });
  it("retains admission and draft guards after an unclassified installer outcome and refuses duplicate/late actions", async () => {
    const r = rig();
    await r.updates.act("check");
    await r.updates.act("download");
    r.driver.install = vi.fn(() => Promise.reject(new Error("private installer uncertainty")));
    const result = await r.updates.act("restart");
    expect(result.phase).toBe("error");
    expect(result.message).toContain("unknown");
    expect(JSON.stringify(result)).not.toContain("private");
    expect(r.guards.resume).not.toHaveBeenCalled();
    expect(r.guards.releaseDrafts).not.toHaveBeenCalled();
    await r.updates.act("restart");
    await r.updates.act("check");
    await r.updates.act("download");
    expect(r.driver.install).toHaveBeenCalledOnce();
    expect(r.driver.check).toHaveBeenCalledOnce();
  });
  it("surfaces a recovery refusal and keeps guards closed instead of presenting ready", async () => {
    const r = rig();
    await r.updates.act("check");
    await r.updates.act("download");
    r.guards.stopDaemon = vi.fn(() => Promise.reject(new Error("stop uncertain")));
    r.guards.resume = vi.fn(() => Promise.reject(new Error("sensitive recovery error")));
    const result = await r.updates.act("restart");
    expect(result.phase).toBe("error");
    expect(result.message).toContain("Recovery");
    expect(JSON.stringify(result)).not.toContain("sensitive");
    expect(r.guards.releaseDrafts).not.toHaveBeenCalled();
    await r.updates.act("restart");
    expect(r.guards.stopDaemon).toHaveBeenCalledOnce();
  });
  it("a positively launched installer keeps all fences and never claims replacement completion", async () => {
    const r = rig();
    await r.updates.act("check");
    await r.updates.act("download");
    const result = await r.updates.act("restart");
    expect(result.phase).toBe("restarting");
    expect(result.message).toContain("Waiting");
    expect(r.guards.resume).not.toHaveBeenCalled();
    expect(r.guards.releaseDrafts).not.toHaveBeenCalled();
    await r.updates.act("restart");
    expect(r.driver.install).toHaveBeenCalledOnce();
  });
  it("passes one exact token through prepare, stop and proven non-launch recovery", async () => {
    const r = rig();
    r.driver.install = vi.fn(() => Promise.resolve("not-launched" as const));
    await r.updates.act("check");
    await r.updates.act("download");
    expect((await r.updates.act("restart")).phase).toBe("ready");
    const token = vi.mocked(r.guards.prepareDaemon).mock.calls[0]![0];
    expect(r.guards.stopDaemon).toHaveBeenCalledExactlyOnceWith(token);
    expect(r.guards.resume).toHaveBeenCalledExactlyOnceWith(token);
    expect(r.guards.releaseDrafts).toHaveBeenCalledOnce();
  });
  it.each(["wrong-token", "stop", "installer"] as const)(
    "does not accept %s refusal as proof that preparation made no claim",
    async (stage) => {
      const r = rig();
      let token = "";
      r.guards.prepareDaemon = vi.fn(async (captured) => {
        token = captured;
        if (stage === "wrong-token") throw new UpdatePreflightRefusal("foreign-token", "refused");
      });
      if (stage === "stop")
        r.guards.stopDaemon = vi.fn(async () => {
          throw new UpdatePreflightRefusal(token, "refused");
        });
      if (stage === "installer")
        r.driver.install = vi.fn(async () => {
          throw new UpdatePreflightRefusal(token, "refused");
        });
      r.guards.resume = vi.fn(async () => {
        throw new Error("claim recovery uncertain");
      });
      await r.updates.act("check");
      await r.updates.act("download");
      expect((await r.updates.act("restart")).phase).toBe("error");
      expect(r.guards.releaseDrafts).not.toHaveBeenCalled();
      expect(r.guards.resume).toHaveBeenCalledTimes(stage === "installer" ? 0 : 1);
      await r.updates.act("restart");
      expect(r.guards.prepareDaemon).toHaveBeenCalledOnce();
    },
  );
});
describe("update IPC", () => {
  it("accepts only the three literal actions", () => {
    expect(["check", "download", "restart"].every(isUpdateAction)).toBe(true);
    for (const value of [null, {}, ["restart"], "install", 0]) expect(isUpdateAction(value)).toBe(false);
  });
  it("requires all windows, ignores foreign senders and stale acknowledgements", async () => {
    let callback!: (sender: number, value: unknown) => void;
    let nonce = "";
    const unlisten = vi.fn();
    const pending = prepareDrafts({
      ids: [1, 2],
      send: (n) => {
        nonce = n;
      },
      listen: (cb) => {
        callback = cb;
        return unlisten;
      },
    });
    callback(1, { nonce: "stale", ready: true });
    callback(99, { nonce, ready: true });
    callback(1, { nonce, ready: true });
    expect(unlisten).not.toHaveBeenCalled();
    callback(2, { nonce, ready: true });
    await pending;
    expect(unlisten).toHaveBeenCalledOnce();
  });
  it("fails closed on a hung renderer", async () => {
    vi.useFakeTimers();
    const pending = prepareDrafts({ ids: [1], send: () => undefined, listen: () => () => undefined });
    const assertion = expect(pending).rejects.toThrow("renderer unavailable");
    await vi.advanceTimersByTimeAsync(5000);
    await assertion;
    vi.useRealTimers();
  });
});
