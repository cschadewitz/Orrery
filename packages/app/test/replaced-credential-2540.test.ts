/**
 * The app's side of a credential that is replaced while it is in use (#2540): the push stream moves
 * to the new one before the old one is revoked, and a request that the revocation overtook is sent
 * again. Neither is a refusal, so nothing that was read under the connection's grant is dropped.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { z } from "zod";
import { DaemonClient } from "../src/client/daemon-client.js";
import {
  DaemonSubscription,
  REOPEN_TIMEOUT_MS,
  type SocketHandlers,
  type SubscriptionState,
} from "../src/client/subscription.js";
import { ConnectionMachine } from "../src/main/connection-state.js";

describe("the push stream", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  interface Fake {
    handlers: SocketHandlers;
    token: string | undefined;
    sent: { id: number }[];
    closed: boolean;
  }
  function harness() {
    const sockets: Fake[] = [];
    const states: SubscriptionState[] = [];
    const credential = { now: "old" };
    const grants: (number | undefined)[] = [];
    const shown: string[] = [];
    const machine = new ConnectionMachine({
      onChange: ({ state }) => shown.push(state),
      hello: () => new Promise(() => undefined),
      onAuthority: (grant) => grants.push(grant),
    });
    const stream = new DaemonSubscription({
      url: "ws://127.0.0.1:1",
      params: {},
      auth: { tokens: { read: () => credential.now, refresh: () => false } },
      onNotification: () => undefined,
      onState: (state, retries) => {
        states.push(state);
        machine.linkChanged(state, retries);
      },
      socket: (_url, handlers, protocols) => {
        const fake: Fake = { handlers, token: protocols?.at(-1), sent: [], closed: false };
        sockets.push(fake);
        return {
          send: (text) => fake.sent.push(JSON.parse(text) as { id: number }),
          close: () => (fake.closed = true),
        };
      },
    });
    const live = () => {
      const socket = sockets.at(-1)!;
      socket.handlers.onOpen();
      const { id } = socket.sent.at(-1)!;
      const result = { subscriptionId: "sub-1", replayed: 0 };
      socket.handlers.onMessage(JSON.stringify({ kind: "response", id, ok: true, result }));
      return socket;
    };
    return { sockets, states, stream, live, credential, machine, grants, shown };
  }

  it("is opened again with the new credential, and says so once it is live", async () => {
    const { stream, sockets, states, live, credential, machine, grants, shown } = harness();
    const first = live();
    const { authority } = machine;
    credential.now = "new";
    let reopened: boolean | undefined;
    void stream.reopen().then((done) => (reopened = done));
    // Gone already: what the old credential's revocation closes later is nothing of ours.
    expect(first.closed).toBe(true);
    first.handlers.onClose(4401);
    await vi.advanceTimersByTimeAsync(1_000);
    expect(sockets).toHaveLength(2);
    expect(sockets[1]!.token).not.toBe(first.token);
    expect(sockets[1]!.token).toContain("new");
    expect(reopened).toBeUndefined();
    live();
    await vi.advanceTimersByTimeAsync(0);
    expect(reopened).toBe(true);
    expect(states).toEqual(["live", "reconnecting", "live"]);
    // To the page it is a dropped socket: the same grant, and it never read as anything but live.
    expect(machine.authority).toBe(authority);
    expect(grants).toEqual([]);
    expect(new Set(shown)).toEqual(new Set(["live"]));
    stream.close();
  });

  it("says no when it does not come back in time or is refused, and yes when nobody wants it any more", async () => {
    const late = harness();
    late.live();
    const inTime = late.stream.reopen();
    await vi.advanceTimersByTimeAsync(REOPEN_TIMEOUT_MS);
    await expect(inTime).resolves.toBe(false);
    late.stream.close();

    const refused = harness();
    refused.live();
    const accepted = refused.stream.reopen();
    await vi.advanceTimersByTimeAsync(1_000);
    refused.sockets.at(-1)!.handlers.onClose(4401);
    await expect(accepted).resolves.toBe(false);
    refused.stream.close();

    const left = harness();
    left.live();
    const wanted = left.stream.reopen();
    left.stream.close();
    await expect(wanted).resolves.toBe(true);
    await expect(left.stream.reopen()).resolves.toBe(true);
  });
});

describe("a request", () => {
  function client(credentials: string[]) {
    const sent: string[] = [];
    let at = 0;
    const onAuthFailure = vi.fn();
    const asked = new DaemonClient(
      "http://127.0.0.1:1",
      async (_url, init) => {
        const token = new Headers(init?.headers).get("authorization")!.replace("Bearer ", "");
        sent.push(token);
        // Revoked while it is on its way.
        at = credentials.length - 1;
        const { id } = JSON.parse(init!.body as string) as { id: number };
        return token === "good"
          ? Response.json({ kind: "response", id, ok: true, result: "done" })
          : Response.json(
              { kind: "response", id, ok: false, error: { code: "AUTH_INVALID", message: "" } },
              { status: 401 },
            );
      },
      { auth: { read: () => credentials[at], refresh: () => false }, onAuthFailure },
    );
    return { sent, onAuthFailure, call: () => asked.call("runs.list", {}, z.string()) };
  }

  it("that was sent with the replaced credential is sent once more, with the new one", async () => {
    const { sent, onAuthFailure, call } = client(["replaced", "good"]);
    await expect(call()).resolves.toBe("done");
    expect(sent).toEqual(["replaced", "good"]);
    expect(onAuthFailure).not.toHaveBeenCalled();
  });

  it("is refused when the credential is the one there is, or the next one is refused too", async () => {
    const same = client(["revoked"]);
    await expect(same.call()).rejects.toMatchObject({ error: { code: "AUTH_INVALID" } });
    expect(same.sent).toEqual(["revoked"]);
    expect(same.onAuthFailure).toHaveBeenCalledOnce();
    const both = client(["replaced", "revoked"]);
    await expect(both.call()).rejects.toMatchObject({ error: { code: "AUTH_INVALID" } });
    expect(both.sent).toEqual(["replaced", "revoked"]);
    expect(both.onAuthFailure).toHaveBeenCalledOnce();
  });
});
