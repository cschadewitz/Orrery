// @vitest-environment happy-dom
/**
 * #2008: the dashboard's shell renders in both of its sources, as text only. The screens are
 * #2009's; this holds the frame they will sit in.
 */
import { afterEach, describe, expect, it } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import { Shell } from "../src/Shell.js";
import { dashboardSource } from "../src/source.js";
import { counted } from "../src/words.js";

afterEach(cleanup);

describe("the dashboard shell", () => {
  it("says it is served by the daemon when there are no fixtures", () => {
    expect(dashboardSource(null)).toEqual({ kind: "daemon" });
    render(<Shell source={dashboardSource(null)} />);
    expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("Orrery");
    expect(screen.getByRole("status").textContent).toMatch(/This daemon serves its dashboard here/);
  });

  it("says how many fixture packets it plays back", () => {
    const source = dashboardSource({ "overview/ok.json": {}, "session/ok.json": {} });
    expect(source.kind).toBe("fixtures");
    render(<Shell source={source} />);
    expect(screen.getByRole("status").textContent).toMatch(/Playing back 2\u00a0fixture packets/);
  });

  it("counts with a noun that agrees", () => {
    expect([counted(0, "packet"), counted(1, "packet"), counted(2, "packet")]).toEqual([
      "0\u00a0packets",
      "1\u00a0packet",
      "2\u00a0packets",
    ]);
  });
});
