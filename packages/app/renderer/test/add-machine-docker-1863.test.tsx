// @vitest-environment happy-dom
/**
 * Add a machine's Docker path (#1863): with the incubating `docker-images` flag (the bridge's
 * `dockerMachines`), Add a machine has a "Running in Docker" choice that shows the steps (a TLS
 * sidecar, a credential issued with `docker exec`) and opens the HTTPS connection form. It never
 * inspects or sets a server up over SSH. It is absent where saved HTTPS connections are not
 * offered, and where they are offered by the experimental `tailnet-hosts` flag alone.
 */
import { afterEach, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type {
  DaemonConnectionBridge,
  DaemonTargetSnapshot,
  HttpsConnectionsBridge,
  HttpsConnectionView,
  RemoteProfilesBridge,
} from "../../src/daemon-connection.js";
import { ConnectionDialog } from "../src/daemon-connection/dialog.js";
import { harness, stubMatchMedia } from "./harness.js";

afterEach(cleanup);

const URL_B = "https://orrery.example.test";

function rig({
  withHttps,
  withDocker = withHttps,
  intent,
}: {
  withHttps: boolean;
  withDocker?: boolean;
  intent?: "add-machine";
}) {
  let list: HttpsConnectionView[] = [];
  const https: HttpsConnectionsBridge = {
    list: vi.fn(async () => list),
    save: vi.fn(async (input) => {
      const view = { id: "box", name: input.name, url: input.url, hasCredential: false };
      list = [...list, view];
      return { ok: true as const, value: view };
    }),
    remove: vi.fn(async () => ({ ok: true as const, value: null })),
    importCredential: vi.fn(async () => ({ ok: true as const, value: null })),
    forgetCredential: vi.fn(async () => ({ ok: false as const, message: "unused" })),
  };
  const profiles: RemoteProfilesBridge = {
    list: vi.fn(async () => []),
    save: vi.fn(async () => ({ ok: false as const, message: "unused" })),
    remove: vi.fn(async () => ({ ok: false as const, message: "unused" })),
    importCredential: vi.fn(async () => ({ ok: false as const, message: "unused" })),
    forgetHostKey: vi.fn(async () => ({ ok: false as const, message: "unused" })),
    useAutomaticSignIn: vi.fn(async () => ({ ok: false as const, message: "unused" })),
    inspectServer: vi.fn(async () => ({ ok: false as const, message: "unused" })),
    setUpServer: vi.fn(async () => ({ ok: false as const, message: "unused" })),
  };
  const snapshot: DaemonTargetSnapshot = {
    epoch: 1,
    url: "http://localhost:6722",
    source: "bundled",
    environmentOverride: false,
  };
  const bridge: DaemonConnectionBridge = {
    read: () => snapshot,
    subscribe: () => () => {},
    show: vi.fn(),
    onShow: () => () => {},
    cancel: vi.fn(),
    activate: vi.fn(),
    connect: vi.fn(async () => ({ ok: true as const })),
    profiles,
    ...(withHttps ? { https } : {}),
    ...(withDocker ? { dockerMachines: true as const } : {}),
  };
  stubMatchMedia(1200);
  const h = harness();
  render(
    <h.Providers>
      <ConnectionDialog bridge={bridge} target={snapshot} {...(intent ? { intent } : {})} close={vi.fn()} />
    </h.Providers>,
  );
  return { https, profiles, dispose: () => h.dispose() };
}

it("shows the Docker steps and the HTTPS form, and never sets a server up over SSH", async () => {
  const r = rig({ withHttps: true });
  await screen.findByText("No HTTPS connections yet.");
  fireEvent.click(screen.getByText("Running in Docker…"));
  const steps = screen.getByRole("region", { name: "Running in Docker" });
  expect(within(steps).getByText(/docker exec <container> orrery auth issue/)).toBeTruthy();
  const group = screen.getByRole("group", { name: "HTTPS connection" });
  const name = within(group).getByLabelText(/^Name/);
  await waitFor(() => expect(document.activeElement).toBe(name));
  fireEvent.change(name, { target: { value: "Docker box" } });
  fireEvent.change(within(group).getByLabelText(/^URL/), { target: { value: URL_B } });
  fireEvent.click(screen.getByText("Save connection"));
  await waitFor(() => expect(r.https.save).toHaveBeenCalledWith({ name: "Docker box", url: URL_B }));
  await screen.findByText("No credential yet");
  expect(r.profiles.inspectServer).not.toHaveBeenCalled();
  expect(r.profiles.setUpServer).not.toHaveBeenCalled();
  expect(r.profiles.save).not.toHaveBeenCalled();
  fireEvent.click(screen.getByText("Close Docker steps"));
  expect(screen.queryByRole("region", { name: "Running in Docker" })).toBeNull();
  r.dispose();
});

it("lets Add a machine switch from the SSH editor to the Docker path", async () => {
  const r = rig({ withHttps: true, intent: "add-machine" });
  fireEvent.click(await screen.findByText("Running in Docker instead…"));
  expect(screen.getByRole("region", { name: "Running in Docker" })).toBeTruthy();
  expect(screen.getByRole("group", { name: "HTTPS connection" })).toBeTruthy();
  // The SSH editor and its setup caption are gone.
  expect(screen.queryByText(/systemd user service/)).toBeNull();
  expect(r.profiles.setUpServer).not.toHaveBeenCalled();
  r.dispose();
});

it("offers no Docker path where saved HTTPS connections are not offered", async () => {
  const r = rig({ withHttps: false });
  await screen.findByText("Add a machine…");
  expect(screen.queryByText("Running in Docker…")).toBeNull();
  r.dispose();
});

it("offers no Docker path where saved HTTPS connections come from tailnet-hosts alone", async () => {
  const r = rig({ withHttps: true, withDocker: false });
  await screen.findByText("No HTTPS connections yet.");
  expect(screen.getByText("Add a machine…")).toBeTruthy();
  expect(screen.queryByText("Running in Docker…")).toBeNull();
  r.dispose();
});

it("offers no switch to the Docker path from Add a machine with tailnet-hosts alone", async () => {
  const r = rig({ withHttps: true, withDocker: false, intent: "add-machine" });
  await screen.findByText(/systemd user service/);
  expect(screen.queryByText("Running in Docker instead…")).toBeNull();
  r.dispose();
});
