/**
 * Saved HTTPS connections (#1646): the store (URL rules, sealed credential bound to its URL,
 * import tickets, in-use refusals) and how a saved URL connection picks up the credential
 * through the Workspace.
 */
import { PROTOCOL_VERSION, type HelloResult } from "@orrery/protocol";
import { CredentialBindingMismatch, CredentialSlots, type SecretCipher } from "@orrery/protocol/remote-access";
import { copyFileSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { DaemonClient } from "../src/client/daemon-client.js";
import type { DaemonTokenSource } from "../src/client/auth.js";
import { DaemonSubscription } from "../src/client/subscription.js";
import { HttpsConnections, httpsEndpoint, type HttpsConnection } from "../src/main/https-connections.js";
import { ConnectionTarget } from "../src/main/connection-target.js";
import { Workspace, type WorkspaceDeps } from "../src/main/workspace.js";

const TOKEN = "orrery_live_0123456789abcdefghij";
const OTHER = "orrery_live_zyxwvutsrqponmlkjihg";
const URL_A = "https://lab.tailnet-1234.ts.net";
const cipher: SecretCipher = {
  isEncryptionAvailable: () => true,
  encryptString: (value) => Buffer.from(`sealed:${Buffer.from(value).toString("base64")}`),
  decryptString: (value) => Buffer.from(value.toString().replace(/^sealed:/, ""), "base64").toString(),
};

const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
  vi.restoreAllMocks();
});
function store(inUse?: (connection: HttpsConnection) => boolean) {
  const dir = mkdtempSync(join(tmpdir(), "orrery-https-"));
  dirs.push(dir);
  return { dir, connections: new HttpsConnections({ dir, cipher, platform: "darwin", ...(inUse ? { inUse } : {}) }) };
}

describe("saved HTTPS connections (#1646)", () => {
  it("only takes an https URL without credentials, query parameters or fragments", () => {
    expect(httpsEndpoint(`${URL_A}/`)).toBe(URL_A);
    for (const bad of [
      "http://lab.tailnet-1234.ts.net",
      "https://user:pw@lab.tailnet-1234.ts.net",
      `${URL_A}?token=x`,
      `${URL_A}#x`,
      "lab.tailnet-1234.ts.net",
    ])
      expect(() => httpsEndpoint(bad)).toThrow();
    const { connections } = store();
    expect(() => connections.save({ name: "Lab", url: "http://lab:6722" })).toThrow(/HTTPS/);
    expect(connections.list()).toEqual([]);
  });

  it("saves, reloads and refuses a second connection to the same URL", () => {
    const { dir, connections } = store();
    const saved = connections.save({ name: "Lab host", url: `${URL_A}/` });
    expect(saved).toEqual({ id: "lab-host", name: "Lab host", url: URL_A, hasCredential: false });
    expect(() => connections.save({ name: "Again", url: URL_A })).toThrow(/already uses that URL/);
    const reloaded = new HttpsConnections({ dir, cipher, platform: "darwin" });
    expect(reloaded.list()).toEqual([saved]);
    expect(reloaded.byUrl(`${URL_A}/`)?.id).toBe("lab-host");
  });

  it("ignores a damaged file instead of guessing", () => {
    const { dir } = store();
    writeFileSync(
      join(dir, "connections.json"),
      JSON.stringify({ version: 1, connections: [{ id: "x", url: "http://x" }] }),
    );
    vi.spyOn(console, "warn").mockImplementation(() => {});
    expect(new HttpsConnections({ dir, cipher, platform: "darwin" }).list()).toEqual([]);
  });

  it("seals the imported credential, never shows it, and hands it only to that exact URL", async () => {
    const { dir, connections } = store();
    const { id } = connections.save({ name: "Lab", url: URL_A });
    const view = await connections.importCredential(connections.ticket(id), `${TOKEN}\n`);
    expect(view).toEqual({ id, name: "Lab", url: URL_A, hasCredential: true });
    expect(JSON.stringify(view)).not.toContain(TOKEN);
    const sealed = readdirSync(join(dir, "credentials"));
    expect(sealed).toEqual([`${id}.credential`]);
    expect(readFileSync(join(dir, "credentials", sealed[0]!), "utf8")).not.toContain(TOKEN);
    expect(readFileSync(join(dir, "connections.json"), "utf8")).not.toContain(TOKEN);
    expect((await connections.credentialFor(`${URL_A}/`))?.read()).toBe(TOKEN);
    expect(await connections.credentialFor("https://other.tailnet-1234.ts.net")).toBeUndefined();
    expect(await connections.credentialFor(`${URL_A}/sub`)).toBeUndefined();
  });

  it("shows a credential it can no longer read, and asks to import it again (#2378)", async () => {
    const { dir, connections } = store();
    const { id } = connections.save({ name: "Lab", url: URL_A });
    await connections.importCredential(connections.ticket(id), TOKEN);
    const moved: SecretCipher = {
      ...cipher,
      decryptString: (value) => {
        if (!value.toString().startsWith("new:")) throw new Error("Error while decrypting the ciphertext");
        return Buffer.from(value.toString().slice(4), "base64").toString();
      },
      encryptString: (value) => Buffer.from(`new:${Buffer.from(value).toString("base64")}`),
    };
    const after = new HttpsConnections({ dir, cipher: moved, platform: "win32" });
    expect(after.list()[0]).toMatchObject({ hasCredential: true, credentialUnreadable: true });
    await expect(after.credentialFor(URL_A)).rejects.toThrow(
      "can no longer be read on this computer. Import it again.",
    );
    const view = await after.importCredential(after.ticket(id), TOKEN);
    expect(view).toEqual({ id, name: "Lab", url: URL_A, hasCredential: true });
    expect((await after.credentialFor(URL_A))?.read()).toBe(TOKEN);
  });

  it("refuses a value that is not a credential", async () => {
    const { connections } = store();
    const { id } = connections.save({ name: "Lab", url: URL_A });
    await expect(connections.importCredential(connections.ticket(id), "not a token")).rejects.toThrow(/credential/);
    expect(connections.list()[0]?.hasCredential).toBe(false);
  });

  it("drops the credential when the URL changes, and keeps it on a rename", async () => {
    const { connections } = store();
    const { id } = connections.save({ name: "Lab", url: URL_A });
    await connections.importCredential(connections.ticket(id), TOKEN);
    expect(connections.save({ id, name: "Renamed", url: URL_A }).hasCredential).toBe(true);
    const moved = connections.save({ id, name: "Renamed", url: "https://new.tailnet-1234.ts.net" });
    expect(moved.hasCredential).toBe(false);
    expect(await connections.credentialFor("https://new.tailnet-1234.ts.net")).toBeUndefined();
  });

  it("refuses an import whose connection changed while the file was being chosen", async () => {
    const { connections } = store();
    const { id } = connections.save({ name: "Lab", url: URL_A });
    const ticket = connections.ticket(id);
    connections.save({ id, name: "Lab", url: "https://new.tailnet-1234.ts.net" });
    await expect(connections.importCredential(ticket, TOKEN)).rejects.toThrow(/changed/);
    expect(connections.list()[0]?.hasCredential).toBe(false);
    const removed = connections.ticket(id);
    connections.remove(id);
    await expect(connections.importCredential(removed, TOKEN)).rejects.toThrow(/no longer exists/);
  });

  it("removes the sealed credential with the connection, and a new one of the same name starts empty", async () => {
    const { dir, connections } = store();
    const { id } = connections.save({ name: "Lab", url: URL_A });
    await connections.importCredential(connections.ticket(id), TOKEN);
    connections.remove(id);
    expect(readdirSync(join(dir, "credentials"))).toEqual([]);
    expect(connections.save({ name: "Lab", url: URL_A }).hasCredential).toBe(false);
  });

  it("never changes the connection in use underneath it", async () => {
    let using = false;
    const { connections } = store(() => using);
    const { id } = connections.save({ name: "Lab", url: URL_A });
    await connections.importCredential(connections.ticket(id), TOKEN);
    using = true;
    expect(() => connections.remove(id)).toThrow(/another daemon/);
    expect(() => connections.forgetCredential(id)).toThrow(/another daemon/);
    expect(() => connections.save({ id, name: "Lab", url: "https://new.tailnet-1234.ts.net" })).toThrow(
      /another daemon/,
    );
    await expect(connections.importCredential(connections.ticket(id), OTHER)).rejects.toThrow(/another daemon/);
    // A rename changes nothing the connection uses.
    expect(connections.save({ id, name: "Renamed", url: URL_A }).name).toBe("Renamed");
    expect((await connections.credentialFor(URL_A))?.read()).toBe(TOKEN);
  });
});

describe("the credential is bound to its exact endpoint (#1646)", () => {
  it("seals the endpoint with the token and opens only for that endpoint", async () => {
    const { dir } = store();
    const slots = new CredentialSlots(join(dir, "slots"), cipher, "darwin");
    await slots.write("a", TOKEN, URL_A);
    expect(await slots.read("a", URL_A)).toBe(TOKEN);
    await expect(slots.read("a", "https://other.tailnet-1234.ts.net")).rejects.toBeInstanceOf(
      CredentialBindingMismatch,
    );
    // A profile's unbound read never takes a bound slot as a bare token.
    await expect(slots.read("a")).rejects.toThrow(/Invalid stored/);
    await expect(slots.write("b", TOKEN, "https://x\nhttps://y")).rejects.toThrow(/binding/);
  });

  it("refuses a slot restored or copied under another connection's metadata", async () => {
    const { dir, connections } = store();
    const a = connections.save({ name: "A", url: URL_A });
    const b = connections.save({ name: "B", url: "https://b.tailnet-1234.ts.net" });
    await connections.importCredential(connections.ticket(a.id), TOKEN);
    copyFileSync(join(dir, "credentials", `${a.id}.credential`), join(dir, "credentials", `${b.id}.credential`));
    expect(connections.list().find((view) => view.id === b.id)?.hasCredential).toBe(true);
    await expect(connections.credentialFor("https://b.tailnet-1234.ts.net")).rejects.toThrow(/another endpoint/);
    // And an unbound token written straight into the slot is not taken either.
    await new CredentialSlots(join(dir, "credentials"), cipher, "darwin").write(b.id, OTHER);
    await expect(connections.credentialFor("https://b.tailnet-1234.ts.net")).rejects.toThrow();
    expect((await connections.credentialFor(URL_A))?.read()).toBe(TOKEN);
  });

  it("checks the connection again after the keychain answers, and on every use", async () => {
    // A Linux keyring whose answer waits until the test releases it.
    let release!: () => void;
    const gate = new Promise<void>((done) => (release = done));
    let waiting = false;
    const keyring: SecretCipher = {
      ...cipher,
      isAsyncEncryptionAvailable: async () => true,
      encryptStringAsync: async (value) => Buffer.concat([Buffer.from("v11"), cipher.encryptString(value)]),
      decryptStringAsync: async (value) => {
        if (waiting) await gate;
        return { result: cipher.decryptString(value.subarray(3)), shouldReEncrypt: false };
      },
    };
    const dir = mkdtempSync(join(tmpdir(), "orrery-https-"));
    dirs.push(dir);
    const connections = new HttpsConnections({ dir, cipher: keyring, platform: "linux" });
    const { id } = connections.save({ name: "Lab", url: URL_A });
    await connections.importCredential(connections.ticket(id), TOKEN);

    waiting = true;
    const pending = connections.credentialFor(URL_A);
    connections.forgetCredential(id);
    await connections.importCredential(connections.ticket(id), OTHER);
    release();
    await expect(pending).rejects.toThrow(/changed while connecting/);
    waiting = false;

    // A source handed out stops working once the connection's credential changes underneath it.
    const source = await connections.credentialFor(URL_A);
    expect(source?.read()).toBe(OTHER);
    connections.save({ id, name: "Renamed", url: URL_A });
    expect(source?.read()).toBe(OTHER);
    connections.forgetCredential(id);
    expect(() => source?.read()).toThrow(/changed while connecting/);
    await connections.importCredential(connections.ticket(id), TOKEN);
    const moved = await connections.credentialFor(URL_A);
    connections.save({ id, name: "Renamed", url: "https://new.tailnet-1234.ts.net" });
    expect(() => moved?.read()).toThrow(/changed while connecting/);
    const removed = await connections.credentialFor("https://new.tailnet-1234.ts.net");
    expect(removed).toBeUndefined();
  });
});

describe("concurrent credential imports (#1646)", () => {
  it("a stale import neither overwrites nor removes the newer successful one", async () => {
    // A Linux keyring that holds the first seal open until the test releases it.
    let release!: () => void;
    const gate = new Promise<void>((done) => (release = done));
    let seals = 0;
    const keyring: SecretCipher = {
      ...cipher,
      isAsyncEncryptionAvailable: async () => true,
      encryptStringAsync: async (value) => {
        if (seals++ === 0) await gate;
        return Buffer.concat([Buffer.from("v11"), cipher.encryptString(value)]);
      },
      decryptStringAsync: async (value) => ({
        result: cipher.decryptString(value.subarray(3)),
        shouldReEncrypt: false,
      }),
    };
    const dir = mkdtempSync(join(tmpdir(), "orrery-https-"));
    dirs.push(dir);
    const connections = new HttpsConnections({ dir, cipher: keyring, platform: "linux" });
    const { id } = connections.save({ name: "Lab", url: URL_A });
    const ticket = connections.ticket(id);
    const stale = connections.importCredential(ticket, TOKEN);
    await connections.importCredential(connections.ticket(id), OTHER);
    release();
    await expect(stale).rejects.toThrow(/changed while the credential was being chosen/);
    expect((await connections.credentialFor(URL_A))?.read()).toBe(OTHER);
    expect(readdirSync(join(dir, "credentials"))).toEqual([`${id}.credential`]);
  });

  it("clears staging slots an interrupted import left behind, and only those", async () => {
    const { dir, connections } = store();
    const { id } = connections.save({ name: "Lab", url: URL_A });
    await connections.importCredential(connections.ticket(id), TOKEN);
    writeFileSync(join(dir, "credentials", `${id}--staged-0badf00d.credential`), "leftover");
    // Only that exact pattern: anything else with the marker in its name is left alone.
    for (const other of [`${id}--staged-0badf00d.credential.bak`, `${id}--staged-xyz.credential`])
      writeFileSync(join(dir, "credentials", other), "keep");
    const reopened = new HttpsConnections({ dir, cipher, platform: "darwin" });
    expect(readdirSync(join(dir, "credentials")).sort()).toEqual(
      [`${id}--staged-0badf00d.credential.bak`, `${id}--staged-xyz.credential`, `${id}.credential`].sort(),
    );
    expect((await reopened.credentialFor(URL_A))?.read()).toBe(TOKEN);
  });
});

const hello = {
  protocol: PROTOCOL_VERSION,
  orreryVersion: "test",
  capabilities: ["runs.read", "runs.subscribe"] as HelloResult["capabilities"],
  identity: { workspaceId: "2c7bf988-cf11-4f6d-9b36-77a4a7bf714f", instanceId: "44112345-b16c-44ba-831d-a66f44488f66" },
};
const reply = (result: unknown) => new Response(JSON.stringify({ kind: "response", id: 1, ok: true, result }));

function rig(options: { savedUrl?: string; explicitUrl?: string; hasCredential?: boolean } = {}) {
  const clients: { url: string; auth: DaemonTokenSource | undefined }[] = [];
  const asked: string[] = [];
  const auth: DaemonTokenSource = { read: () => TOKEN, refresh: () => false };
  const deps: WorkspaceDeps = {
    savedUrl: options.savedUrl,
    explicitUrl: options.explicitUrl,
    savedUrlHasCredential: options.hasCredential ?? false,
    urlCredential: async (url) => {
      asked.push(url);
      return url === URL_A ? auth : undefined;
    },
    defaultPath: () => "/workspace",
    defaultUrl: "http://localhost:6722",
    findEntry: () => "daemon.mjs",
    start: async () => ({ url: "http://localhost:8888", pid: 1, stop: async () => {} }),
    client: (url, clientOptions) => {
      clients.push({ url, auth: clientOptions.auth });
      return new DaemonClient(url, async () => reply(hello));
    },
    subscribe: () =>
      new DaemonSubscription({
        url: "ws://localhost",
        params: {},
        onNotification: () => {},
        socket: () => ({ send: () => {}, close: () => {} }),
      }),
    onSwitch: vi.fn(),
    onSnapshot: vi.fn(),
    onDaemonGone: vi.fn(),
    onTarget: vi.fn(),
  };
  return { workspace: new Workspace(deps), clients, asked };
}

describe("a saved HTTPS connection through the workspace (#1646)", () => {
  it("is inert until launch reads its credential, then connects with it", async () => {
    const r = rig({ savedUrl: URL_A, hasCredential: true });
    expect(r.clients[0]).toEqual({ url: "", auth: undefined });
    await r.workspace.connect();
    expect(r.clients.at(-1)).toEqual({ url: URL_A, auth: expect.objectContaining({}) });
    expect(r.clients.at(-1)?.auth?.read()).toBe(TOKEN);
    expect(r.workspace.connectionTarget).toMatchObject({ source: "saved", url: URL_A });
    await r.workspace.close();
  });

  it("never gives the environment's URL a saved credential", async () => {
    const r = rig({ explicitUrl: URL_A });
    await r.workspace.connect();
    expect(r.asked).toEqual([]);
    expect(r.clients.at(-1)).toEqual({ url: URL_A, auth: undefined });
    await r.workspace.close();
  });

  it("connects a chosen URL with the credential saved for it, and other URLs without", async () => {
    const r = rig();
    await r.workspace.connect();
    const target = new ConnectionTarget({
      prepare: (request, source) => r.workspace.prepareConnection(request, source),
      save: () => {},
      guard: async () => true,
      release: () => {},
    });
    await target.connect(`${URL_A}/`);
    expect(r.clients.at(-1)?.url).toBe(URL_A);
    expect(r.clients.at(-1)?.auth?.read()).toBe(TOKEN);
    await target.connect("https://other.tailnet-1234.ts.net");
    expect(r.clients.at(-1)).toEqual({ url: "https://other.tailnet-1234.ts.net", auth: undefined });
    await r.workspace.close();
  });
});
