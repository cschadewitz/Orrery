// @vitest-environment happy-dom
/**
 * A step's Insert variable suggestions belong to the daemon target and grant they were read under
 * (#1525 review): a change to either drops what was shown and any read in flight.
 */
import { afterEach, describe, expect, it } from "vitest";
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { useStepVariables } from "../src/template-authoring/use-step-variables.js";
import { fakeBridge } from "./fake-bridge.js";

const teardown: (() => void)[] = [];
afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
});

const draftOf = (input: string) => ({
  ok: true,
  result: {
    draft: {
      document: { id: "review-work", nodes: { review: { type: "agent", inputs: [{ kind: "x", as: input }] } } },
    },
    editable: true,
  },
});

function setup() {
  const fake = fakeBridge();
  let epoch = 1;
  const listeners = new Set<() => void>();
  fake.bridge.daemonConnection = {
    read: () => ({ epoch, url: "http://localhost:6722", source: "saved", environmentOverride: false }),
    subscribe: (listener: () => void) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    onShow: () => () => {},
    show: () => {},
    cancel: () => {},
    activate: () => {},
    connect: async () => ({ ok: true }),
  } as unknown as NonNullable<typeof fake.bridge.daemonConnection>;
  const pending: ((answer: unknown) => void)[] = [];
  (fake.bridge as unknown as { workflowDrafts: unknown }).workflowDrafts = {
    call: () => new Promise((done) => pending.push(done)),
  };
  fake.connect({ ...fake.connection, methods: [...(fake.connection.methods ?? []), "workflowDrafts.get"] });
  teardown.push(fake.install());
  const hook = renderHook(() => useStepVariables({ workflowId: "review-work", nodeId: "review" }));
  const inputs = () => hook.result.current?.map((entry) => entry.snippet);
  return {
    pending,
    inputs,
    retarget: () => {
      epoch += 1;
      for (const listener of listeners) listener();
    },
    regrant: () => fake.connect({ ...fake.connection, authority: (fake.connection.authority ?? 0) + 1 }),
  };
}

describe("a step's suggestions and the daemon scope (#1525 review)", () => {
  it("never shows a read answered after the grant moved, and reads again under the new grant", async () => {
    const s = setup();
    await waitFor(() => expect(s.pending).toHaveLength(1));
    act(() => s.regrant());
    await waitFor(() => expect(s.pending).toHaveLength(2));
    await act(async () => s.pending[0]!(draftOf("firstGrant")));
    expect(s.inputs()).toBeUndefined();
    await act(async () => s.pending[1]!(draftOf("secondGrant")));
    expect(s.inputs()).toEqual(["{{ inputs.secondGrant.content }}"]);
  });

  it("drops what was shown as soon as the app points at another daemon, and reads the new one", async () => {
    const s = setup();
    await waitFor(() => expect(s.pending).toHaveLength(1));
    await act(async () => s.pending[0]!(draftOf("firstTarget")));
    expect(s.inputs()).toEqual(["{{ inputs.firstTarget.content }}"]);
    act(() => s.retarget());
    expect(s.inputs()).toBeUndefined();
    await waitFor(() => expect(s.pending).toHaveLength(2));
    await act(async () => s.pending[1]!(draftOf("otherTarget")));
    expect(s.inputs()).toEqual(["{{ inputs.otherTarget.content }}"]);
  });

  it("drops what was shown when access is lost and given back on the same target", async () => {
    const s = setup();
    await waitFor(() => expect(s.pending).toHaveLength(1));
    await act(async () => s.pending[0]!(draftOf("before")));
    act(() => s.regrant());
    expect(s.inputs()).toBeUndefined();
  });
});
