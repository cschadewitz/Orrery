// @vitest-environment happy-dom
/**
 * #2008, #2009: the dashboard's frame. Landmarks (banner, navigation once signed in, main), a
 * skip link to the content, and exactly one polite live region. Every string is text.
 */
import { afterEach, describe, expect, it } from "vitest";
import { cleanup, render, screen } from "@testing-library/preact";
import { Shell } from "../src/Shell.js";
import { dashboardSource } from "../src/source.js";
import { Connection } from "../src/ui.js";
import { counted } from "../src/words.js";

afterEach(cleanup);

describe("the dashboard shell", () => {
  it("signed out: a banner and a main, no navigation, one polite live region", () => {
    expect(dashboardSource(null)).toEqual({ kind: "daemon" });
    render(<Shell source={dashboardSource(null)} announcement="You signed out." />);
    expect(screen.getByRole("banner").textContent).toContain("Orrery");
    expect(screen.getByRole("main").id).toBe("main");
    expect(screen.queryByRole("navigation")).toBeNull();
    expect(screen.queryByRole("button", { name: "Sign out" })).toBeNull();
    const live = document.querySelectorAll("[aria-live]");
    expect(live).toHaveLength(1);
    expect(live[0]!.getAttribute("aria-live")).toBe("polite");
    expect(live[0]!.textContent).toBe("You signed out.");
    expect(screen.getByRole("link", { name: "Skip to content" }).getAttribute("href")).toBe("#main");
  });

  it("signed in: the daemon's name as text, the connection, the navigation and sign out", () => {
    render(
      <Shell
        source={dashboardSource(null)}
        signedIn={{
          route: { screen: "runs" },
          daemonName: "<b>build</b>",
          connection: <Connection link="reconnecting" lastHeard={Date.UTC(2026, 9, 4, 12)} />,
          onSignOut: () => {},
        }}
      />,
    );
    const banner = screen.getByRole("banner");
    expect(banner.textContent).toContain("<b>build</b>");
    expect(banner.querySelector("b")).toBeNull();
    expect(banner.textContent).toMatch(/reconnecting.*last heard/);
    const nav = screen.getByRole("navigation", { name: "Dashboard" });
    expect([...nav.querySelectorAll("a")].map((a) => a.textContent)).toEqual([
      "Overview",
      "Runs",
      "Attention",
      "Agents",
    ]);
    expect(screen.getByRole("link", { name: "Runs" }).getAttribute("aria-current")).toBe("page");
    expect(screen.getByRole("button", { name: "Sign out" })).toBeTruthy();
  });

  it("counts with a noun that agrees", () => {
    expect([counted(0, "packet"), counted(1, "packet"), counted(2, "packet")]).toEqual([
      "0 packets",
      "1 packet",
      "2 packets",
    ]);
  });
});
