/**
 * `DaemonClient.openSocket` (#1903, the coordinator relay): a connection of its own to the daemon's
 * socket, carrying the client's credential as the push stream does, and refusing to carry it where it
 * may not go.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { DaemonClient, DaemonClientError } from "../src/client/daemon-client.js";
import { socketProtocols, type SocketFactory } from "../src/client/subscription.js";

const HANDLERS = { onOpen: () => {}, onMessage: () => {}, onClose: () => {} };

function factory() {
  const opened: { url: string; protocols?: string[] | undefined }[] = [];
  const socket: SocketFactory = (url, _handlers, protocols) => {
    opened.push({ url, protocols });
    return { send: () => {}, close: () => {} };
  };
  return { socket, opened };
}

afterEach(() => vi.unstubAllGlobals());

describe("DaemonClient.openSocket (#1903)", () => {
  it("opens the daemon's socket with the client's credential, over the client's transport", () => {
    const { socket, opened } = factory();
    const client = new DaemonClient("http://127.0.0.1:7000", fetch, {
      socket,
      requireAuthentication: true,
      auth: { read: () => "tok", refresh: () => false },
    });
    expect(client.openSocket(HANDLERS)).toBeDefined();
    expect(opened).toEqual([{ url: client.socketUrl, protocols: socketProtocols("tok") }]);
  });

  it("uses the platform's WebSocket when the client has no transport of its own", () => {
    const made: { url: string; protocols: unknown }[] = [];
    vi.stubGlobal(
      "WebSocket",
      class {
        constructor(url: string, protocols: unknown) {
          made.push({ url, protocols });
        }
        close() {}
      },
    );
    const client = new DaemonClient("http://127.0.0.1:7000", fetch);
    client.openSocket(HANDLERS).close();
    expect(made).toEqual([{ url: client.socketUrl, protocols: undefined }]);
  });

  it("opens without a credential where none is needed", () => {
    const { socket, opened } = factory();
    new DaemonClient("http://127.0.0.1:7000", fetch, { socket }).openSocket(HANDLERS);
    expect(opened[0]!.protocols).toBeUndefined();
  });

  it("opens nothing without a credential it requires, or to a destination a credential may not go", () => {
    const { socket, opened } = factory();
    expect(() =>
      new DaemonClient("http://127.0.0.1:7000", fetch, {
        socket,
        requireAuthentication: true,
        auth: { read: () => undefined, refresh: () => false },
      }).openSocket(HANDLERS),
    ).toThrow(DaemonClientError);
    expect(() =>
      new DaemonClient("http://build-box:6722", fetch, {
        socket,
        auth: { read: () => "tok", refresh: () => false },
      }).openSocket(HANDLERS),
    ).toThrow(/HTTPS/);
    expect(opened).toEqual([]);
  });
});
