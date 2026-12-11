// Repository enrollment for feedback triggers (#449; incubating `feedback-triggers`, #1852):
// names are resolved to ids once, and every later decision binds to those ids.
import { describe, expect, it } from "vitest";
import { OrreryError } from "@orrery/core";
import { InMemoryFeedbackBindingStore } from "@orrery/store";
import {
  enrollFeedbackRepository,
  setFeedbackBindingEnabled,
  unenrollFeedbackBinding,
  type FeedbackEnrollmentRequest,
  type FeedbackProviderDirectory,
} from "../src/triggers/enrollment.js";

const digest = (c: string) => `sha256:${c.repeat(64)}`;

/** A provider that knows a few names, case-insensitively, and may answer under another spelling. */
function directory(overrides: Partial<FeedbackProviderDirectory> = {}): FeedbackProviderDirectory {
  const users: Record<string, { id: number; login: string }> = {
    "reviewer-a": { id: 5001, login: "Reviewer-A" },
    "reviewer-b": { id: 5002, login: "reviewer-b" },
    "old-name": { id: 5003, login: "new-name" },
    alias: { id: 5001, login: "alias" },
  };
  return {
    repository: async (name) => {
      if (name.toLowerCase() === "acme/widgets") return { id: 7001, fullName: "acme/widgets" };
      if (name === "acme/old") return { id: 7002, fullName: "acme/renamed" };
      throw new OrreryError("CONFIG_INVALID", "no such repository");
    },
    user: async (login) => {
      const user = users[login.toLowerCase()];
      if (!user) throw new OrreryError("CONFIG_INVALID", "no such user");
      return user;
    },
    tokenAccount: async () => ({ id: 6001, login: "orrery-bot" }),
    label: async (_repo, name) => ({ id: 3001, name: name === "No-Bot" ? "no-bot" : name }),
    ...overrides,
  };
}

const request: FeedbackEnrollmentRequest = {
  workspaceId: "ws_1",
  repository: "acme/widgets",
  reviewers: ["reviewer-a", "reviewer-b"],
  sourceSecret: "gh-read",
  publishSecret: "gh-write",
  workflowId: "address-feedback",
  agentId: "codex",
  verify: [["pnpm", "test"]],
};

/** A credential store stand-in that records what was issued and revoked. */
function principals() {
  const issued: string[] = [];
  const revoked: string[] = [];
  return {
    issued,
    revoked,
    issue: async (binding: { bindingId: string }) => {
      issued.push(binding.bindingId);
      return { id: `feedback-trigger.${binding.bindingId}`, credentialId: `cred${issued.length}` };
    },
    revoke: async (principal: { credentialId: string }) => {
      revoked.push(principal.credentialId);
      return true;
    },
  };
}

function deps(store = new InMemoryFeedbackBindingStore(), dir = directory()) {
  return {
    store,
    directory: dir,
    checkProfile: async () => ({ profileDigest: digest("d") }),
    principals: principals(),
    newId: () => "fb-0000000000000001",
  };
}

describe("enrollFeedbackRepository", () => {
  it("stores ids for the repository, the reviewers and the token's account, enrolling", async () => {
    const store = new InMemoryFeedbackBindingStore();
    const binding = await enrollFeedbackRepository(
      { ...request, prepare: ["pnpm", "install", "--offline"], optOutLabel: "no-bot" },
      deps(store),
    );
    expect(binding).toMatchObject({
      bindingId: "fb-0000000000000001",
      revision: 1,
      state: "enrolling",
      repositoryId: 7001,
      repositoryName: "acme/widgets",
      reviewers: [
        { id: 5001, login: "Reviewer-A" },
        { id: 5002, login: "reviewer-b" },
      ],
      tokenAccountId: 6001,
      profileDigest: digest("d"),
      optOutLabelId: 3001,
      prepare: ["pnpm", "install", "--offline"],
      protectedBranches: ["main", "release/*"],
      principal: { id: "feedback-trigger.fb-0000000000000001", credentialId: "cred1" },
    });
    expect(binding.baseline).toBeUndefined();
    expect(await store.get(binding.bindingId)).toEqual(binding);
  });

  it("refuses a name the provider answers for under another spelling (a rename or redirect)", async () => {
    await expect(enrollFeedbackRepository({ ...request, repository: "acme/old" }, deps())).rejects.toThrow(
      /answers for acme\/old as acme\/renamed/,
    );
    await expect(enrollFeedbackRepository({ ...request, reviewers: ["old-name"] }, deps())).rejects.toThrow(
      /as new-name/,
    );
    await expect(enrollFeedbackRepository({ ...request, optOutLabel: "No-Bot" }, deps())).rejects.toThrow(/label/);
  });

  it("refuses two names for one account, a name twice, and a malformed name", async () => {
    await expect(enrollFeedbackRepository({ ...request, reviewers: ["reviewer-a", "alias"] }, deps())).rejects.toThrow(
      /one account/,
    );
    await expect(
      enrollFeedbackRepository({ ...request, reviewers: ["reviewer-a", "REVIEWER-A"] }, deps()),
    ).rejects.toThrow(/twice/);
    await expect(enrollFeedbackRepository({ ...request, reviewers: [] }, deps())).rejects.toThrow(/at least one/);
    await expect(enrollFeedbackRepository({ ...request, reviewers: ["a b"] }, deps())).rejects.toThrow(/login/);
    await expect(enrollFeedbackRepository({ ...request, repository: "widgets" }, deps())).rejects.toThrow(
      /owner\/name/,
    );
  });

  it("refuses a repository already enrolled in the workspace, by id", async () => {
    const store = new InMemoryFeedbackBindingStore();
    await enrollFeedbackRepository(request, deps(store));
    await expect(
      enrollFeedbackRepository({ ...request, repository: "ACME/Widgets" }, { ...deps(store), newId: () => "fb-2" }),
    ).rejects.toThrow(/already enrolled as fb-0000000000000001/);
  });

  it("stores nothing and issues no principal when the profile check or the provider refuses", async () => {
    const store = new InMemoryFeedbackBindingStore();
    const refused = { ...deps(store), checkProfile: () => Promise.reject(new Error("profile refused")) };
    await expect(enrollFeedbackRepository(request, refused)).rejects.toThrow("profile refused");
    const offline = deps(store, directory({ tokenAccount: () => Promise.reject(new Error("401")) }));
    await expect(enrollFeedbackRepository(request, offline)).rejects.toThrow("401");
    expect(await store.list()).toEqual([]);
    expect([...refused.principals.issued, ...offline.principals.issued]).toEqual([]);
  });

  it("revokes the principal it issued when the binding cannot be stored", async () => {
    const store = new InMemoryFeedbackBindingStore();
    const failing = deps(store);
    failing.store.create = () => Promise.reject(new Error("disk full"));
    await expect(enrollFeedbackRepository(request, failing)).rejects.toThrow("disk full");
    expect(failing.principals.issued).toEqual(["fb-0000000000000001"]);
    expect(failing.principals.revoked).toEqual(["cred1"]);
  });
});

describe("enable, disable and unenroll", () => {
  async function enrolled(
    state: "enabled" | "suspended" = "enabled",
    reason?: "profile-changed" | "profile-unsupported" | "principal-revoked",
  ) {
    const store = new InMemoryFeedbackBindingStore();
    const binding = await enrollFeedbackRepository(request, deps(store));
    await store.update(binding.bindingId, 1, (b) => ({
      ...b,
      state,
      ...(reason ? { reason } : {}),
      baseline: { maxPrNumber: 40, completedAt: "2026-12-10T12:00:00Z" },
    }));
    return { store, id: binding.bindingId };
  }

  it("disables and enables an enrolled binding, a revision each", async () => {
    const { store, id } = await enrolled();
    expect(await setFeedbackBindingEnabled(store, id, false)).toMatchObject({ state: "disabled", revision: 3 });
    expect(await setFeedbackBindingEnabled(store, id, false)).toMatchObject({ revision: 3 });
    expect(await setFeedbackBindingEnabled(store, id, true)).toMatchObject({ state: "enabled", revision: 4 });
  });

  it("will not enable a binding that is still enrolling", async () => {
    const store = new InMemoryFeedbackBindingStore();
    const binding = await enrollFeedbackRepository(request, deps(store));
    await expect(setFeedbackBindingEnabled(store, binding.bindingId, true)).rejects.toThrow(/still enrolling/);
    await expect(setFeedbackBindingEnabled(store, binding.bindingId, false)).rejects.toThrow(/unenroll/);
  });

  it("will not enable a binding suspended over its profile; other suspensions clear on enable", async () => {
    const changed = await enrolled("suspended", "profile-changed");
    await expect(setFeedbackBindingEnabled(changed.store, changed.id, true)).rejects.toThrow(/enroll --update/);
    const revoked = await enrolled("suspended", "principal-revoked");
    const enabled = await setFeedbackBindingEnabled(revoked.store, revoked.id, true);
    expect(enabled.state).toBe("enabled");
    expect(enabled.reason).toBeUndefined();
  });

  it("never reaches enabled from a profile suspension without re-verification, by any order of disable and enable", async () => {
    for (const reason of ["profile-changed", "profile-unsupported"] as const) {
      const { store, id } = await enrolled("suspended", reason);
      const before = await store.get(id);
      // Disable used to clear the reason, after which enable had nothing left to refuse.
      for (const step of [false, true, false, false, true, true]) {
        await expect(setFeedbackBindingEnabled(store, id, step)).rejects.toThrow(
          step ? /enroll --update/ : /already stopped/,
        );
        expect(await store.get(id)).toEqual(before);
      }
      expect(before).toMatchObject({ state: "suspended", reason });
    }
  });

  it("keeps every suspension's reason: a suspended binding is not disabled", async () => {
    const revoked = await enrolled("suspended", "principal-revoked");
    await expect(setFeedbackBindingEnabled(revoked.store, revoked.id, false)).rejects.toThrow(/drop the reason/);
    expect(await revoked.store.get(revoked.id)).toMatchObject({ state: "suspended", reason: "principal-revoked" });
    // It can still be removed.
    await unenrollFeedbackBinding(revoked.store, principals(), revoked.id);
    expect(await revoked.store.list()).toEqual([]);
  });

  it("refuses an enable decided on a stale read when a suspension lands in between", async () => {
    const { store, id } = await enrolled();
    await setFeedbackBindingEnabled(store, id, false);
    const disabled = (await store.get(id))!;
    const raced: typeof store = Object.create(store);
    raced.get = async (bindingId) => {
      const read = await store.get(bindingId);
      // Orrery suspends the binding between the operator's read and write.
      await store.update(id, disabled.revision, (b) => ({ ...b, state: "suspended", reason: "profile-changed" }));
      return read;
    };
    await expect(setFeedbackBindingEnabled(raced, id, true)).rejects.toThrow(/revision/);
    expect(await store.get(id)).toMatchObject({ state: "suspended", reason: "profile-changed" });
  });

  it("unenrolls only a binding that is not enabled, and revokes its principal", async () => {
    const { store, id } = await enrolled();
    const p = principals();
    await expect(unenrollFeedbackBinding(store, p, id)).rejects.toThrow(/disable it first/);
    expect(p.revoked).toEqual([]);
    await setFeedbackBindingEnabled(store, id, false);
    await unenrollFeedbackBinding(store, p, id);
    expect(await store.list()).toEqual([]);
    expect(p.revoked).toEqual(["cred1"]);
    await expect(unenrollFeedbackBinding(store, p, id)).rejects.toThrow(/no feedback binding/);
  });
});
