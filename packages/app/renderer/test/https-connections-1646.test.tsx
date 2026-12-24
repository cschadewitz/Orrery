// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type {
  DaemonConnectionBridge,
  DaemonTargetSnapshot,
  HttpsConnectionsBridge,
  HttpsConnectionView,
} from "../../src/daemon-connection.js";
import { ConnectionDialog } from "../src/daemon-connection/dialog.js";
import { harness, stubMatchMedia } from "./harness.js";
afterEach(cleanup);

const URL_A = "https://lab.tailnet-1234.ts.net";

function rig(views: HttpsConnectionView[], target: Partial<DaemonTargetSnapshot> = {}) {
  let list = views;
  const https: HttpsConnectionsBridge = {
    list: vi.fn(async () => list),
    save: vi.fn(async (input) => {
      const view = { id: "lab", name: input.name, url: input.url, hasCredential: false };
      list = [...list, view];
      return { ok: true as const, value: view };
    }),
    remove: vi.fn(async () => ({ ok: true as const, value: null })),
    importCredential: vi.fn(async () => ({ ok: true as const, value: null })),
    forgetCredential: vi.fn(async (id: string) => ({ ok: true as const, value: { ...list[0]!, id } })),
  };
  const bridge: DaemonConnectionBridge = {
    read: () => snapshot,
    subscribe: () => () => {},
    show: vi.fn(),
    onShow: () => () => {},
    cancel: vi.fn(),
    activate: vi.fn(),
    connect: vi.fn(async () => ({ ok: false as const, message: "Credential invalid or revoked." })),
    https,
  };
  const snapshot: DaemonTargetSnapshot = {
    epoch: 1,
    url: "http://localhost:6722",
    source: "bundled",
    environmentOverride: false,
    ...target,
  };
  stubMatchMedia(1200);
  const h = harness();
  render(
    <h.Providers>
      <ConnectionDialog bridge={bridge} target={snapshot} close={vi.fn()} />
    </h.Providers>,
  );
  return { bridge, https, dispose: () => h.dispose() };
}

it("adds an HTTPS connection; nothing secret is typed into the dialog", async () => {
  const r = rig([]);
  await screen.findByText("No HTTPS connections yet.");
  fireEvent.click(screen.getByText("Add HTTPS connection"));
  const group = screen.getByRole("group", { name: "HTTPS connection" });
  fireEvent.change(within(group).getByLabelText(/^Name/), { target: { value: " Lab " } });
  fireEvent.change(within(group).getByLabelText(/^URL/), { target: { value: ` ${URL_A} ` } });
  fireEvent.click(screen.getByText("Save connection"));
  await waitFor(() => expect(r.https.save).toHaveBeenCalledWith({ name: "Lab", url: URL_A }));
  await screen.findByText("No credential yet");
  r.dispose();
});

it("connects by URL only once a credential is imported, and shows a refusal beside the list", async () => {
  const r = rig([{ id: "lab", name: "Lab", url: URL_A, hasCredential: false }]);
  await screen.findByText(URL_A);
  const section = screen.getByRole("region", { name: "HTTPS connections" });
  expect(
    within(section)
      .getByRole("button", { name: /^Connect/ })
      .getAttribute("aria-disabled"),
  ).toBe("true");
  fireEvent.click(within(section).getByText("Import credential…"));
  await waitFor(() => expect(r.https.importCredential).toHaveBeenCalledWith("lab"));
  cleanup();
  const s = rig([{ id: "lab", name: "Lab", url: URL_A, hasCredential: true }]);
  await screen.findByText("Credential in keychain");
  fireEvent.click(within(screen.getByRole("region", { name: "HTTPS connections" })).getByText("Connect"));
  await waitFor(() => expect(s.bridge.connect).toHaveBeenCalledWith(URL_A));
  await screen.findByText("Credential invalid or revoked.");
  r.dispose();
  s.dispose();
});

it("marks the connection in use and keeps it from being changed underneath", async () => {
  const r = rig([{ id: "lab", name: "Lab", url: URL_A, hasCredential: true }], { source: "saved", url: URL_A });
  await screen.findByText(/· connected/);
  const section = screen.getByRole("region", { name: "HTTPS connections" });
  for (const label of ["Edit", "Remove", "Forget credential", "Import credential…"])
    expect(within(section).getByText(label).closest("button")?.getAttribute("aria-disabled")).toBe("true");
  r.dispose();
});

it("says a saved credential can't be read, and offers a retry or a new import (#2378)", async () => {
  const r = rig([{ id: "lab", name: "Lab", url: URL_A, hasCredential: true, credentialUnreadable: true }]);
  await screen.findByText("Saved credential can't be read");
  const section = screen.getByRole("region", { name: "HTTPS connections" });
  expect(within(section).queryByText("Credential in keychain")).toBeNull();
  fireEvent.click(within(section).getByText("Connect"));
  await waitFor(() => expect(r.bridge.connect).toHaveBeenCalledWith(URL_A));
  await screen.findByText("Credential invalid or revoked.");
  fireEvent.click(within(section).getByText("Import credential…"));
  await waitFor(() => expect(r.https.importCredential).toHaveBeenCalledWith("lab"));
  r.dispose();
});
