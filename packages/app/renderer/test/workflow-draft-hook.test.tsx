// @vitest-environment happy-dom
/**
 * The editor's connection to its draft (#180, #181): `useWorkflowDraft` over a scripted
 * `window.orrery.workflowDrafts`. What it must get right is the refusals - a stale revision
 * re-reads the draft and says so, any other refusal is said and the draft kept - and that
 * every call names the revision the previous one produced.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, renderHook, waitFor } from "@testing-library/react";
import type { WorkflowDraftView } from "@orrery/protocol";
import type { WorkflowDraftBridge } from "../../src/workflow-draft-bridge.js";
import type { DaemonTargetSnapshot } from "../../src/daemon-connection.js";
import { readDaemon } from "../src/workflow/create-offer.js";
import { useWorkflowDraft } from "../src/workflow/editor/use-workflow-draft.js";
import { readConnectionScope } from "../src/chrome/use-connection-scope.js";
import { movableDaemonTarget } from "./fake-bridge.js";
import { installBridge } from "./harness.js";

const teardown: (() => void)[] = [];
afterEach(() => {
  while (teardown.length) teardown.pop()?.();
});

const view = (revision: number): WorkflowDraftView => ({
  workflowId: "ai-sdlc",
  owner: { principalId: "local", you: true },
  revision,
  createdAt: "2026-10-10T12:00:00.000Z",
  updatedAt: "2026-10-10T12:00:00.000Z",
  base: { version: "1", revision: "sha256:base", current: true, text: "", document: {} },
  text: "",
  document: {},
  layout: { graphs: {} },
  issues: [],
  dirty: revision > 0,
  canUndo: revision > 0,
  canRedo: false,
});

type Answer = { ok: true; result: unknown } | { ok: false; error: { code: string; message: string } };
const refusal = (code: string, message = ""): Answer => ({ ok: false, error: { code, message } });

/** The draft bridge, answering each method from `answers` (a function of the params) or with the next view. */
function drafts(answers: Record<string, (params: Record<string, unknown>) => Answer | Promise<Answer>> = {}) {
  const fake = installBridge();
  teardown.push(fake.install());
  let revision = 0;
  const call = vi.fn(async (method: string, params: Record<string, unknown>): Promise<Answer> => {
    const answer = answers[method];
    if (answer) return answer(params);
    if (method === "workflowDrafts.open") return { ok: true, result: view(revision) };
    revision += 1;
    return { ok: true, result: view(revision) };
  });
  fake.bridge.workflowDrafts = { call } as unknown as WorkflowDraftBridge;
  return { fake, call };
}

async function ready(answers?: Parameters<typeof drafts>[0]) {
  const bridge = drafts(answers);
  const hook = renderHook(() => useWorkflowDraft("ai-sdlc"));
  await waitFor(() => expect(hook.result.current.state.phase).toBe("ready"));
  return { ...bridge, hook };
}

const revisionOf = (hook: Awaited<ReturnType<typeof ready>>["hook"]) => {
  const state = hook.result.current.state;
  return state.phase === "ready" ? state.draft.revision : undefined;
};

describe("useWorkflowDraft", () => {
  it("is unavailable on a daemon with no draft methods, and reloading there does nothing", async () => {
    const fake = installBridge();
    teardown.push(fake.install());
    const { result } = renderHook(() => useWorkflowDraft("ai-sdlc"));
    expect(result.current.state).toEqual({
      phase: "unavailable",
      reason: "This app cannot edit workflows on this daemon.",
    });
    await act(() => result.current.reload());
    expect(await result.current.apply([{ op: "tidy" }], readDaemon())).toBe(false);
  });

  it("says why a draft could not be opened, by message or else by code", async () => {
    drafts({ "workflowDrafts.open": () => refusal("UNAUTHORIZED", "Not yours.") });
    const named = renderHook(() => useWorkflowDraft("ai-sdlc"));
    await waitFor(() => expect(named.result.current.state).toEqual({ phase: "error", error: "Not yours." }));
    named.unmount();
    drafts({ "workflowDrafts.open": () => refusal("NOT_FOUND") });
    const coded = renderHook(() => useWorkflowDraft("ai-sdlc"));
    await waitFor(() => expect(coded.result.current.state).toEqual({ phase: "error", error: "NOT_FOUND" }));
  });

  it("drops an open that answers after the editor is gone", async () => {
    let answer!: (value: Answer) => void;
    drafts({ "workflowDrafts.open": () => new Promise<Answer>((resolve) => (answer = resolve)) });
    const { result, unmount } = renderHook(() => useWorkflowDraft("ai-sdlc"));
    unmount();
    await act(async () => answer({ ok: true, result: view(0) }));
    expect(result.current.state.phase).toBe("loading");
  });

  it("sends edits one at a time, each against the revision the last one produced", async () => {
    let release!: () => void;
    const held = new Promise<void>((resolve) => (release = resolve));
    const { hook, call } = await ready({
      "workflowDrafts.apply": async (params) => {
        await held;
        return { ok: true, result: view((params.expectedRevision as number) + 1) };
      },
    });
    let first!: Promise<boolean>;
    let second!: Promise<boolean>;
    act(() => {
      first = hook.result.current.apply([{ op: "tidy" }], readDaemon());
      second = hook.result.current.apply([{ op: "tidy" }], readDaemon());
    });
    await waitFor(() => expect(hook.result.current.busy).toBe(true));
    // The second waits for the first: one call is out, not two.
    expect(call.mock.calls.filter(([method]) => method === "workflowDrafts.apply")).toHaveLength(1);
    release();
    await act(async () => {
      expect(await first).toBe(true);
      expect(await second).toBe(true);
    });
    const applies = call.mock.calls.filter(([method]) => method === "workflowDrafts.apply");
    expect(applies.map(([, params]) => params.expectedRevision)).toEqual([0, 1]);
    expect(revisionOf(hook)).toBe(2);
    expect(hook.result.current.busy).toBe(false);
  });

  it("re-reads the draft when another window moved it on, and says so", async () => {
    const { hook, call } = await ready({
      "workflowDrafts.apply": () => refusal("CONFIG_STALE", "The draft changed in another window."),
      "workflowDrafts.get": () => ({
        ok: true,
        result: { draft: view(7), layout: { graphs: {} }, editable: true },
      }),
    });
    await act(async () => expect(await hook.result.current.apply([{ op: "tidy" }], readDaemon())).toBe(false));
    expect(call).toHaveBeenCalledWith("workflowDrafts.get", { workflowId: "ai-sdlc" }, readConnectionScope());
    expect(hook.result.current.conflict).toBe("The draft changed in another window.");
    expect(revisionOf(hook)).toBe(7);
    act(() => hook.result.current.clearMessage());
    expect(hook.result.current.conflict).toBeUndefined();
  });

  it("keeps the draft when the re-read is refused or finds no draft", async () => {
    let reread: Answer = refusal("TRANSPORT", "The daemon went away.");
    const { hook } = await ready({
      "workflowDrafts.undo": () => refusal("CONFIG_STALE"),
      "workflowDrafts.get": () => reread,
    });
    await act(() => hook.result.current.undo(readDaemon()));
    expect(hook.result.current.message).toBe("The daemon went away.");
    expect(revisionOf(hook)).toBe(0);
    reread = { ok: true, result: { draft: null, layout: { graphs: {} }, editable: true } };
    await act(() => hook.result.current.reload());
    expect(revisionOf(hook)).toBe(0);
  });

  it("says any other refusal and keeps the draft, for every call", async () => {
    const no = () => refusal("VALIDATION", "No.");
    const { hook } = await ready({
      "workflowDrafts.apply": no,
      "workflowDrafts.redo": no,
      "workflowDrafts.review": no,
      "workflowDrafts.publish": no,
      "workflowDrafts.discard": no,
    });
    await act(async () => expect(await hook.result.current.apply([{ op: "tidy" }], readDaemon())).toBe(false));
    expect(hook.result.current.message).toBe("No.");
    act(() => hook.result.current.clearMessage());
    await act(() => hook.result.current.redo(readDaemon()));
    expect(hook.result.current.message).toBe("No.");
    await act(async () => expect(await hook.result.current.review(readDaemon())).toBeUndefined());
    await act(async () => expect(await hook.result.current.publish("token", readDaemon())).toBeUndefined());
    await act(async () => expect(await hook.result.current.discard(readDaemon())).toBe(false));
    expect(revisionOf(hook)).toBe(0);
  });

  it("undoes and redoes, and clears what the last refusal said", async () => {
    let refuse = true;
    const { hook } = await ready({
      "workflowDrafts.apply": () => (refuse ? refusal("VALIDATION", "No.") : { ok: true, result: view(1) }),
    });
    await act(() => hook.result.current.apply([{ op: "tidy" }], readDaemon()));
    expect(hook.result.current.message).toBe("No.");
    refuse = false;
    await act(() => hook.result.current.undo(readDaemon()));
    expect(hook.result.current.message).toBeUndefined();
    await act(() => hook.result.current.redo(readDaemon()));
    expect(revisionOf(hook)).toBe(2);
  });

  it("reviews, then publishes that review, after which nothing more is sent", async () => {
    const review = { revision: 0, baseVersion: "1", nextVersion: "2", baseText: "", text: "", reviewToken: "t-1" };
    const published = { workflowId: "ai-sdlc", version: "2" };
    const { hook, call } = await ready({
      "workflowDrafts.review": () => ({ ok: true, result: review }),
      "workflowDrafts.publish": () => ({ ok: true, result: published }),
    });
    await act(async () => expect(await hook.result.current.review(readDaemon())).toEqual(review));
    await act(async () => expect(await hook.result.current.publish("t-1", readDaemon())).toEqual(published));
    expect(call).toHaveBeenLastCalledWith(
      "workflowDrafts.publish",
      { workflowId: "ai-sdlc", expectedRevision: 0, reviewToken: "t-1" },
      readConnectionScope(),
    );
    await act(async () => expect(await hook.result.current.apply([{ op: "tidy" }], readDaemon())).toBe(false));
    expect(call).toHaveBeenCalledTimes(3);
  });

  it("discards the draft, after which nothing more is sent", async () => {
    const { hook, call } = await ready({ "workflowDrafts.discard": () => ({ ok: true, result: { discarded: true } }) });
    await act(async () => expect(await hook.result.current.discard(readDaemon())).toBe(true));
    await act(() => hook.result.current.undo(readDaemon()));
    expect(call.mock.calls.map(([method]) => method)).toEqual(["workflowDrafts.open", "workflowDrafts.discard"]);
  });

  it("sends nothing once the editor is gone, and ignores a re-read that lands after", async () => {
    let answer!: (value: Answer) => void;
    const { hook, call } = await ready({
      "workflowDrafts.get": () => new Promise<Answer>((resolve) => (answer = resolve)),
    });
    const reload = hook.result.current.reload();
    hook.unmount();
    answer(refusal("TRANSPORT", "late"));
    await reload;
    expect(hook.result.current.message).toBeUndefined();
    expect(await hook.result.current.apply([{ op: "tidy" }], readDaemon())).toBe(false);
    expect(call.mock.calls.map(([method]) => method)).toEqual(["workflowDrafts.open", "workflowDrafts.get"]);
  });
  it("keeps the newest revision: a re-read older than an edit's result, or than a later re-read, is dropped (#182)", async () => {
    const answers: ((value: Answer) => void)[] = [];
    const { hook } = await ready({
      "workflowDrafts.get": () => new Promise<Answer>((resolve) => answers.push(resolve)),
    });
    const got = (revision: number): Answer => ({
      ok: true,
      result: { draft: view(revision), layout: { graphs: {} }, editable: true },
    });
    // A plain re-read (a refused edit's) that answers after an edit's result is older news.
    let first!: Promise<void>;
    act(() => void (first = hook.result.current.reload()));
    await act(async () => void (await hook.result.current.apply([{ op: "tidy" }], readDaemon())));
    expect(revisionOf(hook)).toBe(1);
    await act(async () => {
      answers[0]!(got(0));
      await first;
    });
    expect(revisionOf(hook)).toBe(1);

    // Of two re-reads, only the one asked last counts, whichever answers first.
    let second!: Promise<void>;
    let third!: Promise<void>;
    act(() => {
      second = hook.result.current.revalidate();
      third = hook.result.current.revalidate();
    });
    expect(hook.result.current.checking).toBe(true);
    await act(async () => {
      answers[2]!(got(3));
      await third;
    });
    expect(revisionOf(hook)).toBe(3);
    expect(hook.result.current.checking).toBe(false);
    await act(async () => {
      answers[1]!(got(2));
      await second;
    });
    expect(revisionOf(hook)).toBe(3);
  });

  it("takes a re-opened draft's lower revision: a new creation is newer news", async () => {
    const { hook } = await ready({
      "workflowDrafts.get": () => ({
        ok: true,
        result: {
          draft: { ...view(0), createdAt: "2026-10-11T12:00:00.000Z" },
          layout: { graphs: {} },
          editable: true,
        },
      }),
    });
    await act(async () => void (await hook.result.current.apply([{ op: "tidy" }], readDaemon())));
    expect(revisionOf(hook)).toBe(1);
    await act(() => hook.result.current.reload());
    expect(revisionOf(hook)).toBe(0);
  });
  describe("across a change of daemon target (#182)", () => {
    function target(fake: ReturnType<typeof drafts>["fake"]) {
      let epoch = 1;
      const listeners = new Set<(snapshot: DaemonTargetSnapshot) => void>();
      const read = (): DaemonTargetSnapshot => ({
        epoch,
        url: "http://localhost:6722",
        source: "saved",
        environmentOverride: false,
      });
      fake.bridge.daemonConnection = {
        read,
        subscribe: (listener) => {
          listeners.add(listener);
          return () => void listeners.delete(listener);
        },
        onShow: () => () => {},
        show: () => {},
        cancel: () => {},
        activate: () => {},
        connect: async () => ({ ok: true }),
      };
      return () => {
        epoch += 1;
        listeners.forEach((listener) => listener(read()));
      };
    }

    it("drops an open from the former target that answers after the new target's read", async () => {
      let answerOpen!: (value: Answer) => void;
      const bridge = drafts({
        "workflowDrafts.open": () => new Promise<Answer>((resolve) => (answerOpen = resolve)),
        "workflowDrafts.get": () => ({
          ok: true,
          result: { draft: view(5), layout: { graphs: {} }, editable: true },
        }),
      });
      const change = target(bridge.fake);
      const hook = renderHook(() => useWorkflowDraft("ai-sdlc"));
      await act(async () => change());
      await waitFor(() => expect(revisionOf(hook)).toBe(5));
      expect(hook.result.current.checking).toBe(false);
      // The former target's open: another creation, so `accept` alone would take it.
      await act(async () => answerOpen({ ok: true, result: { ...view(0), createdAt: "2026-10-09T12:00:00.000Z" } }));
      expect(revisionOf(hook)).toBe(5);
      expect(hook.result.current.checking).toBe(false);
      expect(hook.result.current.state.phase).toBe("ready");
    });

    it.each([
      ["publish", "workflowDrafts.publish"],
      ["discard", "workflowDrafts.discard"],
    ] as const)("ignores a %s that succeeds on the former target after the new target's read", async (name, method) => {
      let answer!: (value: Answer) => void;
      const { fake, call } = drafts({
        [method]: () => new Promise<Answer>((resolve) => (answer = resolve)),
        "workflowDrafts.get": () => ({
          ok: true,
          result: { draft: view(4), layout: { graphs: {} }, editable: true },
        }),
      });
      const change = target(fake);
      const hook = renderHook(() => useWorkflowDraft("ai-sdlc"));
      await waitFor(() => expect(hook.result.current.state.phase).toBe("ready"));
      let pending!: Promise<unknown>;
      act(() => {
        pending =
          name === "publish"
            ? hook.result.current.publish("token-0", readDaemon())
            : hook.result.current.discard(readDaemon());
      });
      await waitFor(() => expect(call.mock.calls.some(([m]) => m === method)).toBe(true));
      await act(async () => change());
      await waitFor(() => expect(revisionOf(hook)).toBe(4));
      await act(async () => {
        answer({
          ok: true,
          result: name === "publish" ? { workflowId: "ai-sdlc", version: "2", apply: {} } : { discarded: true },
        });
        expect(await pending).toBe(name === "publish" ? undefined : false);
      });
      // The draft the new target answered with is still the one held, and can be edited.
      expect(revisionOf(hook)).toBe(4);
      expect(hook.result.current.checking).toBe(false);
      await act(async () => void (await hook.result.current.apply([{ op: "tidy" }], readDaemon())));
      expect(call.mock.calls.filter(([m]) => m === "workflowDrafts.apply").at(-1)![1].expectedRevision).toBe(4);
    });

    it("still reports its own publish when the activation it caused re-validated the draft first (#1373)", async () => {
      let answer!: (value: Answer) => void;
      const { hook, call } = await ready({
        "workflowDrafts.publish": () => new Promise<Answer>((resolve) => (answer = resolve)),
        // The publish removed the draft: the re-read the configuration change starts finds none.
        "workflowDrafts.get": () => ({ ok: true, result: { draft: null, layout: { graphs: {} }, editable: true } }),
      });
      let pending!: Promise<unknown>;
      act(() => {
        pending = hook.result.current.publish("token-0", readDaemon());
      });
      await waitFor(() => expect(call.mock.calls.some(([m]) => m === "workflowDrafts.publish")).toBe(true));
      // `config.changed` from the publish's own activation, ahead of the publish's answer.
      await act(async () => void (await hook.result.current.revalidate()));
      const published = { workflowId: "ai-sdlc", version: "2", apply: {} };
      await act(async () => {
        answer({ ok: true, result: published });
        expect(await pending).toEqual(published);
      });
    });

    it.each(["while its open is still out", "after showing the former target's rows"])(
      "says there is no draft when the new target has none, %s",
      async (when) => {
        let answerOpen: ((value: Answer) => void) | undefined;
        const bridge = drafts({
          ...(when === "while its open is still out"
            ? { "workflowDrafts.open": () => new Promise<Answer>((resolve) => (answerOpen = resolve)) }
            : {}),
          "workflowDrafts.get": () => ({ ok: true, result: { draft: null, layout: { graphs: {} }, editable: true } }),
        });
        const change = target(bridge.fake);
        const hook = renderHook(() => useWorkflowDraft("ai-sdlc"));
        if (!answerOpen) await waitFor(() => expect(hook.result.current.state.phase).toBe("ready"));
        await act(async () => change());
        await waitFor(() => expect(hook.result.current.state.phase).toBe("missing"));
        expect(hook.result.current.checking).toBe(false);
        // The former target's open, answering late, does not bring its draft back.
        if (answerOpen) await act(async () => answerOpen!({ ok: true, result: view(0) }));
        expect(hook.result.current.state.phase).toBe("missing");
      },
    );

    describe("the main process moves before this window is told", () => {
      const COPY = { epoch: 2, identity: { workspaceId: "workspace", instanceId: "other" } };
      const got = (draft: WorkflowDraftView): Answer => ({
        ok: true,
        result: { draft, layout: { graphs: {} }, editable: true },
      });
      const shown = (state: ReturnType<typeof useWorkflowDraft>["state"]) =>
        state.phase === "ready" ? [state.draft.revision, state.daemon.identity?.instanceId] : state.phase;

      it.each(["workflowDrafts.get", "workflowDrafts.apply"])(
        "drops the first daemon's late %s, and takes the other's copy at a lower revision",
        async (method) => {
          let answer!: (value: Answer) => void;
          const late = () => new Promise<Answer>((resolve) => (answer = resolve));
          const answers: Record<string, () => Answer | Promise<Answer>> = {
            "workflowDrafts.open": () => ({ ok: true, result: view(5) }),
            [method]: late,
          };
          const { fake, call } = drafts(answers);
          const daemon = movableDaemonTarget();
          fake.bridge.daemonConnection = daemon.bridge;
          const hook = renderHook(() => useWorkflowDraft("ai-sdlc"));
          await waitFor(() => expect(shown(hook.result.current.state)).toEqual([5, "daemon"]));
          const scope = readConnectionScope();
          await act(async () => {
            if (method === "workflowDrafts.get") void hook.result.current.reload();
            else void hook.result.current.apply([{ op: "tidy" }], readDaemon());
          });
          expect(call.mock.calls.at(-1)).toEqual([method, expect.anything(), scope]);
          expect(hook.result.current.checking).toBe(false);

          daemon.moveUntold(COPY);
          await act(async () => answer(method === "workflowDrafts.get" ? got(view(6)) : { ok: true, result: view(6) }));
          // Not shown, not the other daemon's, and what is on screen is not known to be current.
          expect(shown(hook.result.current.state)).toEqual([5, "daemon"]);
          expect(hook.result.current.checking).toBe(true);

          answers["workflowDrafts.get"] = () => got(view(3));
          await act(async () => daemon.tell());
          expect(shown(hook.result.current.state)).toEqual([3, "other"]);
          expect(hook.result.current.checking).toBe(false);
        },
      );

      describe.each([
        ["another daemon", COPY],
        ["a new instance at the same address", { identity: COPY.identity }],
      ])("to %s", (_which, moved) => {
        const HERE = { epoch: 1, identity: { workspaceId: "workspace", instanceId: "daemon" } };
        type Controller = ReturnType<typeof useWorkflowDraft>;
        const CALLS: Record<string, (now: Controller) => Promise<unknown>> = {
          apply: (now) => now.apply([{ op: "tidy" }], HERE),
          undo: (now) => now.undo(HERE),
          redo: (now) => now.redo(HERE),
          review: (now) => now.review(HERE),
          publish: (now) => now.publish("token-5", HERE),
          discard: (now) => now.discard(HERE),
          dryRun: (now) => now.dryRun({}, 5, HERE, () => true),
        };

        it.each(
          Object.keys(CALLS).flatMap((name) => [
            [name, "pressed before the window is told"],
            [name, "waiting in the queue"],
          ]),
        )("does not send %s, %s", async (name, when) => {
          let answer!: (value: Answer) => void;
          const { fake, call } = drafts({
            "workflowDrafts.open": () => ({ ok: true, result: view(5) }),
            // The copied store has the same draft at the same revision: it would take the call.
            "workflowDrafts.get": () => got(view(5)),
            ...(when === "waiting in the queue" && {
              [name === "undo" ? "workflowDrafts.redo" : "workflowDrafts.undo"]: () =>
                new Promise<Answer>((resolve) => (answer = resolve)),
            }),
          });
          const daemon = movableDaemonTarget();
          fake.bridge.daemonConnection = daemon.bridge;
          const hook = renderHook(() => useWorkflowDraft("ai-sdlc"));
          await waitFor(() => expect(hook.result.current.state.phase).toBe("ready"));
          let pressed!: Promise<unknown>;
          if (when === "waiting in the queue") {
            await act(async () => {
              void (name === "undo" ? hook.result.current.redo(HERE) : hook.result.current.undo(HERE));
              pressed = CALLS[name]!(hook.result.current);
            });
            daemon.moveUntold(moved);
            await act(async () => answer({ ok: true, result: view(6) }));
          } else {
            daemon.moveUntold(moved);
            await act(async () => void (pressed = CALLS[name]!(hook.result.current)));
          }
          await act(async () => expect((await pressed) || undefined).toBeUndefined());
          expect(call.mock.calls.filter(([method]) => method === `workflowDrafts.${name}`)).toHaveLength(0);
          expect(shown(hook.result.current.state)).toEqual([5, "daemon"]);
          expect(hook.result.current.checking).toBe(true);
          expect(hook.result.current.message).toContain("so nothing was sent");
          await act(async () => daemon.tell());
          expect(shown(hook.result.current.state)).toEqual([5, "other"]);
          expect(hook.result.current.checking).toBe(false);
        });

        it.each(Object.keys(CALLS))("does not %s there from a screen still showing the first one", async (name) => {
          const { fake, call } = drafts({
            "workflowDrafts.open": () => ({ ok: true, result: view(5) }),
            "workflowDrafts.get": () => got(view(5)),
          });
          const daemon = movableDaemonTarget();
          fake.bridge.daemonConnection = daemon.bridge;
          const hook = renderHook(() => useWorkflowDraft("ai-sdlc"));
          await waitFor(() => expect(hook.result.current.state.phase).toBe("ready"));
          // The other daemon's own draft is held by now; the press still names the first one.
          await act(async () => daemon.move(moved));
          expect(shown(hook.result.current.state)).toEqual([5, "other"]);
          await act(async () => expect((await CALLS[name]!(hook.result.current)) || undefined).toBeUndefined());
          expect(call.mock.calls.filter(([method]) => method === `workflowDrafts.${name}`)).toHaveLength(0);
          expect(hook.result.current.message).toContain("so nothing was sent");
          // The draft now held is that daemon's own and current: nothing is left waiting for a re-read.
          expect(shown(hook.result.current.state)).toEqual([5, "other"]);
          expect(hook.result.current.checking).toBe(false);
        });
      });

      it.each(["review", "publish", "discard", "dryRun"] as const)(
        "names the connection a %s is for, and drops an answer from before a move",
        async (name) => {
          let answer!: (value: Answer) => void;
          const { fake, call } = drafts({
            "workflowDrafts.open": () => ({ ok: true, result: view(5) }),
            [`workflowDrafts.${name}`]: () => new Promise<Answer>((resolve) => (answer = resolve)),
          });
          const daemon = movableDaemonTarget();
          fake.bridge.daemonConnection = daemon.bridge;
          const hook = renderHook(() => useWorkflowDraft("ai-sdlc"));
          await waitFor(() => expect(hook.result.current.state.phase).toBe("ready"));
          const scope = readConnectionScope();
          const now = hook.result.current;
          let pressed!: Promise<unknown>;
          await act(async () => {
            if (name === "review") pressed = now.review(readDaemon());
            else if (name === "publish") pressed = now.publish("token-5", readDaemon());
            else if (name === "discard") pressed = now.discard(readDaemon());
            else pressed = now.dryRun({}, 5, readDaemon(), () => true);
          });
          expect(call.mock.calls.at(-1)).toEqual([`workflowDrafts.${name}`, expect.anything(), scope]);
          daemon.moveUntold(COPY);
          await act(async () => answer({ ok: true, result: { revision: 5 } }));
          expect((await pressed) || undefined).toBeUndefined();
          expect(hook.result.current.checking).toBe(true);
        },
      );

      it("names a scope main never accepts while the app has no access, and reads again once it has", async () => {
        const answers: Record<string, () => Answer | Promise<Answer>> = {
          "workflowDrafts.get": () => got(view(4)),
        };
        const { fake, call } = drafts(answers);
        fake.bridge.daemonConnection = movableDaemonTarget().bridge;
        fake.bridge.workflowDrafts = {
          call: (method: string, params: Record<string, unknown>, expected?: string) =>
            fake.onExpected(expected, () => call(method, params) as never),
        } as unknown as WorkflowDraftBridge;
        const hook = renderHook(() => useWorkflowDraft("ai-sdlc"));
        await waitFor(() => expect(hook.result.current.state.phase).toBe("ready"));
        const { authority: _none, ...refused } = fake.connection;
        await act(async () => fake.connect(refused));
        // Main is given a grant before this call reaches it, and before the window hears.
        fake.mainActionsConnection({
          epoch: 1,
          grant: 2,
          identity: { workspaceId: "workspace", instanceId: "daemon" },
        });
        await act(async () => expect(await hook.result.current.apply([{ op: "tidy" }], readDaemon())).toBe(false));
        expect(call.mock.calls.filter(([method]) => method === "workflowDrafts.apply")).toHaveLength(0);
        expect(hook.result.current.message).toContain("so this was not sent");
        await act(async () => fake.connect({ ...refused, authority: 2 }));
        expect(shown(hook.result.current.state)).toEqual([4, "daemon"]);
        expect(hook.result.current.checking).toBe(false);
      });

      it.each(["before", "after"])(
        "reads again under the new grant when it hears of it %s its call is refused",
        async (when) => {
          let answer!: (value: Answer) => void;
          const answers: Record<string, () => Answer | Promise<Answer>> = {
            "workflowDrafts.apply": () => new Promise<Answer>((resolve) => (answer = resolve)),
            "workflowDrafts.get": () => got(view(4)),
          };
          const { fake, call } = drafts(answers);
          fake.bridge.daemonConnection = movableDaemonTarget().bridge;
          const hook = renderHook(() => useWorkflowDraft("ai-sdlc"));
          await waitFor(() => expect(hook.result.current.state.phase).toBe("ready"));
          let edit!: Promise<boolean>;
          await act(async () => void (edit = hook.result.current.apply([{ op: "tidy" }], readDaemon())));
          const regrant = () => act(async () => fake.connect({ ...fake.connection, authority: 2 }));
          if (when === "before") await regrant();
          await act(async () => answer(refusal("CONNECTION_STALE", "This was not sent.")));
          expect(await edit).toBe(false);
          if (when === "after") {
            expect(hook.result.current.checking).toBe(true);
            await regrant();
          }
          await waitFor(() => expect(shown(hook.result.current.state)).toEqual([4, "daemon"]));
          expect(hook.result.current.checking).toBe(false);
          expect(hook.result.current.message).toBe("This was not sent.");
          expect(call.mock.calls.at(-1)?.at(-1)).toBe(readConnectionScope());
        },
      );
    });

    it("never sends an edit queued for the former target to the new one", async () => {
      let release!: () => void;
      const held = new Promise<void>((resolve) => (release = resolve));
      const { fake, call } = drafts({
        "workflowDrafts.apply": async (params) => {
          await held;
          return { ok: true, result: view((params.expectedRevision as number) + 1) };
        },
        "workflowDrafts.get": () => ({
          ok: true,
          result: { draft: view(9), layout: { graphs: {} }, editable: true },
        }),
      });
      const change = target(fake);
      const hook = renderHook(() => useWorkflowDraft("ai-sdlc"));
      await waitFor(() => expect(hook.result.current.state.phase).toBe("ready"));
      let first!: Promise<boolean>;
      let second!: Promise<boolean>;
      act(() => {
        first = hook.result.current.apply([{ op: "tidy" }], readDaemon());
        second = hook.result.current.apply([{ op: "tidy" }], readDaemon());
      });
      await waitFor(() => expect(call.mock.calls.some(([method]) => method === "workflowDrafts.apply")).toBe(true));
      await act(async () => change());
      release();
      await act(async () => {
        expect(await first).toBe(true); // sent before the change, and applied there
        expect(await second).toBe(false); // asked for the old target: never sent
      });
      const applies = call.mock.calls.filter(([method]) => method === "workflowDrafts.apply");
      expect(applies).toHaveLength(1);
      // The first's reply belongs to the old target; the new target's read stands.
      expect(revisionOf(hook)).toBe(9);
      expect(hook.result.current.checking).toBe(false);
    });
  });
});
