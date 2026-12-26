// @vitest-environment happy-dom
/**
 * App preferences on the Config surface against the fake preload bridge: the theme, the
 * density, the pane boundaries, notifications and updates. They are the person's, written to
 * the app's own preference store and never to `config.set`.
 *
 * The legacy configuration form these tests once sat beside was retired by #1367; the
 * configuration studio's own tests cover the form, the reviewed save and the raw view.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { ConfigSetParams } from "@orrery/protocol";
import { ConfigProvider } from "../src/config/config-context.js";
import { ConfigSurface } from "../src/config/config-surface.js";
import { harness, installBridge, type Harness } from "./harness.js";
import type { FakeBridge } from "./fake-bridge.js";
import type { UpdateSnapshot } from "../../src/update-contract.js";
import { SURFACES } from "../src/chrome/surfaces.js";

let fake: FakeBridge;
let h: Harness;
const teardown: (() => void)[] = [];

function renderConfig(): void {
  /* Appearance over the *bridge's* preference store rather than over a memory one: the
     preferences section's whole claim is that it writes through `window.orrery.preferences`. */
  h = harness("darwin", window.orrery.preferences);
  teardown.push(h.dispose);
  const { Providers } = h;
  render(
    <Providers>
      <ConfigProvider>
        <ConfigSurface connection="live" />
      </ConfigProvider>
    </Providers>,
  );
}

beforeEach(() => {
  fake = installBridge();
  teardown.push(fake.install());
});

afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
});

const setsOf = (): ConfigSetParams[] =>
  fake.calls.filter((call) => call.method === "config.set").map((call) => call.params as ConfigSetParams);

describe("app preferences", () => {
  it("are labelled as the app's, and are written the moment they are chosen", async () => {
    renderConfig();
    const section = await screen.findByRole("region", { name: "App preferences" });
    expect(within(section).getByText("App")).toBeTruthy();

    fireEvent.click(within(section).getByRole("button", { name: /^Theme/ }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "dark" }));

    // Straight to the app's own preference store, never to `config.set`: they are the
    // person's, not the workspace's.
    await waitFor(() => expect(window.orrery.preferences.read().theme).toBe("dark"));
    expect(setsOf()).toEqual([]);
    expect(document.documentElement.getAttribute("data-theme")).toBe("dark");
  });

  /**
   * The section draws what is remembered *now* rather than what was remembered when it
   * mounted: `⌘⇧L` cycles the theme from the keyboard map, and a copy taken at mount would
   * leave this screen claiming a theme the window is not in (#175's review).
   */
  it("follows ⌘⇧L rather than the snapshot it mounted with", async () => {
    renderConfig();
    const section = await screen.findByRole("region", { name: "App preferences" });
    const theme = (): string | null => within(section).getByRole("button", { name: /^Theme/ }).textContent;
    expect(theme()).toBe("system");

    /* `findByRole` resolves on the DOM, which React commits before it runs the passive
       effects — and the section subscribes to the preference store in one of those. A
       press dispatched in that window writes the preference and is never heard, which
       leaves the row showing the snapshot it mounted with: the very thing this test says
       does not happen, failing about once in a dozen runs for a reason a person could
       never produce. The flush closes the window. */
    await act(async () => {});

    act(() => {
      fireEvent.keyDown(window, { key: "L", code: "KeyL", metaKey: true, shiftKey: true });
    });

    await waitFor(() => expect(theme()).toBe(window.orrery.preferences.read().theme));
    expect(theme()).not.toBe("system");
  });

  /**
   * The third remembered appearance, and the one a person can set by *accident* (#280). A
   * theme and a density are chosen from a menu; a pane width is a drag, and the only other
   * way back to the design's default is `Enter` or a double-click on the boundary itself.
   */
  it("lists a boundary once it has been dragged, and nothing while every one is at its default", async () => {
    renderConfig();
    const said: string[] = [];
    teardown.push(h.announcements.subscribe((sentence) => said.push(sentence)));
    const section = await screen.findByRole("region", { name: "App preferences" });
    await act(async () => {});

    /* Nothing dragged, so nothing listed: five rows all reading "default" would be five rows
       saying nothing, and would bury the theme and the densities that are worth reading. */
    expect(within(section).queryByText("Sidebar size")).toBeNull();
    expect(within(section).queryByRole("button", { name: /^Restore/ })).toBeNull();

    act(() => h.appearance.set({ panes: { sidebar: 400 } }));

    expect(within(section).getByText("Sidebar size")).toBeTruthy();
    expect(within(section).getByText("400px")).toBeTruthy();

    fireEvent.click(within(section).getByRole("button", { name: "Restore the sidebar" }));

    /* A deletion rather than a write of the token's value: `panes` holds only what somebody
       chose, so absent is what "default" means and the next change to the token reaches here. */
    await waitFor(() => expect(window.orrery.preferences.read().panes.sidebar).toBeUndefined());
    expect(within(section).queryByText("Sidebar size")).toBeNull();
    expect(said).toContain("Sidebar back to its default size.");
  });

  it("says a stacked boundary as the share of its column it is, because that is what is kept", async () => {
    renderConfig();
    const section = await screen.findByRole("region", { name: "App preferences" });
    await act(async () => {});

    act(() => h.appearance.set({ panes: { "runs-tree": 0.42 } }));

    /* Not a px count (#281): the run tree's size is a ratio, and reporting it in px would be
       inventing a window height — the very thing storing it as a ratio exists to avoid. */
    expect(within(section).getByText("42% of its column")).toBeTruthy();
  });
});

describe("app preferences are a short list (#1359)", () => {
  it("has one Density that sets every surface, and reads Mixed while they differ", async () => {
    renderConfig();
    const section = await screen.findByRole("region", { name: "App preferences" });
    await act(async () => {});
    expect(within(section).queryByRole("button", { name: /^Runs density/ })).toBeNull();
    const density = (): HTMLElement => within(section).getByRole("button", { name: /^Density/ });
    expect(density().textContent).toBe("comfortable");
    fireEvent.click(density());
    fireEvent.click(await screen.findByRole("menuitem", { name: "compact" }));
    await waitFor(() => {
      const chosen = window.orrery.preferences.read().density;
      for (const surface of SURFACES) expect(chosen[surface.id]).toBe("compact");
    });
    expect(density().textContent).toBe("compact");
    // The per-surface shortcut still sets one surface on its own; the control says so.
    act(() => h.appearance.set({ density: { [SURFACES[0]!.id]: "comfortable" } }));
    await waitFor(() => expect(density().textContent).toBe("Mixed"));
    expect(setsOf()).toEqual([]);
  });

  it("resets every dragged pane with one Reset layout", async () => {
    renderConfig();
    const section = await screen.findByRole("region", { name: "App preferences" });
    await act(async () => {});
    const reset = within(section).getByRole("button", { name: /^Layout/ });
    expect(reset.textContent).toBe("Reset layout");
    expect(reset.getAttribute("aria-disabled")).toBe("true");
    act(() => h.appearance.set({ panes: { sidebar: 400, "runs-tree": 0.42 } }));
    expect(reset.getAttribute("aria-disabled")).toBeNull();
    fireEvent.click(reset);
    await waitFor(() => expect(window.orrery.preferences.read().panes).toEqual({}));
    expect(within(section).queryByText("Sidebar size")).toBeNull();
  });

  it("sets each notification tier, with permission asks on and the others off by default", async () => {
    renderConfig();
    const section = await screen.findByRole("region", { name: "App preferences" });
    await act(async () => {});
    const tier = (name: string): HTMLElement => within(section).getByRole("button", { name: new RegExp(`^${name}`) });
    expect(tier("Notify on permission asks").getAttribute("aria-pressed")).toBe("true");
    expect(tier("Notify on waiting gates").getAttribute("aria-pressed")).toBe("false");
    expect(tier("Notify on failed runs").getAttribute("aria-pressed")).toBe("false");
    fireEvent.click(tier("Notify on waiting gates"));
    await waitFor(() => expect(window.orrery.preferences.read().alerts.gate).toBe(true));
    expect(tier("Notify on waiting gates").textContent).toBe("On");
    fireEvent.click(tier("Notify on permission asks"));
    await waitFor(() => expect(window.orrery.preferences.read().alerts.permission).toBe(false));
    expect(window.orrery.preferences.read().alerts.failure).toBe(false);
    expect(setsOf()).toEqual([]);
  });

  it("shows tailnet HTTPS as on when Tailnet hosts brings it, and turns it off by name (#2448)", async () => {
    await window.orrery.preferences.write({ experimental: { "tailnet-hosts": true } });
    renderConfig();
    const section = await screen.findByRole("region", { name: "App preferences" });
    const https = () => within(section).getByRole("button", { name: /^Tailnet HTTPS/ });
    const hosts = () => within(section).getByRole("button", { name: /^Tailnet hosts/ });
    expect(https().textContent).toBe("On");
    expect(https().getAttribute("aria-pressed")).toBe("true");
    expect(within(section).getByText(/^On because Tailnet hosts is on\./)).toBeTruthy();

    fireEvent.click(https());
    await waitFor(() => expect(https().textContent).toBe("Off"));
    expect(hosts().textContent).toBe("On");
    expect(within(section).queryByText(/^On because Tailnet hosts/)).toBeNull();
    expect(window.orrery.preferences.read().experimental).toEqual({ "tailnet-hosts": true, "tailnet-https": false });

    fireEvent.click(https());
    await waitFor(() => expect(https().textContent).toBe("On"));
    // Chosen by name now: it stays when Tailnet hosts is turned off.
    fireEvent.click(hosts());
    await waitFor(() => expect(hosts().textContent).toBe("Off"));
    expect(https().textContent).toBe("On");
  });

  it("switches automatic updates through the updater's own state, as the palette row does", async () => {
    let state: UpdateSnapshot = { phase: "idle", current: "0.8.2", automatic: true };
    const listeners = new Set<(next: UpdateSnapshot) => void>();
    const write = window.orrery.preferences.write;
    window.orrery.updates = {
      ...window.orrery.updates,
      read: () => state,
      subscribe: (listener) => {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
    };
    window.orrery.preferences.write = async (patch) => {
      const result = await write(patch);
      if (patch.updates?.automatic !== undefined) {
        state = { ...state, automatic: patch.updates.automatic };
        listeners.forEach((listener) => listener(state));
      }
      return result;
    };
    renderConfig();
    const section = await screen.findByRole("region", { name: "App preferences" });
    await act(async () => {});
    const toggle = (): HTMLElement => within(section).getByRole("button", { name: /^Automatic updates/ });
    expect(toggle().getAttribute("aria-pressed")).toBe("true");
    fireEvent.click(toggle());
    await waitFor(() => expect(toggle().getAttribute("aria-pressed")).toBe("false"));
    expect(window.orrery.preferences.read().updates.automatic).toBe(false);
    // Turned back on from elsewhere (the palette writes the same preference): the toggle follows.
    act(() => {
      state = { ...state, automatic: true };
      listeners.forEach((listener) => listener(state));
    });
    expect(toggle().textContent).toBe("On");
  });

  it("has no automatic updates toggle where the updater is unavailable", async () => {
    renderConfig();
    const section = await screen.findByRole("region", { name: "App preferences" });
    expect(within(section).queryByRole("button", { name: /^Automatic updates/ })).toBeNull();
  });
});

describe("what the preferences say out loud", () => {
  it("reaches the preferences' theme control by its label", async () => {
    renderConfig();
    await screen.findByRole("region", { name: "App preferences" });
    expect(screen.getByLabelText(/^Theme/).tagName).toBe("BUTTON");
  });
});
