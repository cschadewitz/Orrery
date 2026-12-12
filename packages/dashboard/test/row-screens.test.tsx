// @vitest-environment happy-dom
/**
 * #2009: the runs, run, attention and agents screens render from the fixtures in
 * `packages/protocol/fixtures/dashboard-v1/`: the canonical packets and every accepted case of
 * each row kind, each part in each state. A part that is not `ok` says why and shows no row or
 * number; every status is a glyph and a word; a daemon string is text, never markup; a run's
 * link is a path under /dashboard/runs/ whatever its id; nothing shows output, a completion
 * percentage, a time remaining or a cost.
 */
import { afterEach, describe, expect, it } from "vitest";
import { cleanup, render, screen, within } from "@testing-library/preact";
import { STATUS_PRESENTATION } from "@orrery/design";
import { mergeParts, type ReadState } from "../src/controller.js";
import { readPacket, type RowData, type RowKind } from "../src/read-packet.js";
import { href, parseRoute } from "../src/route.js";
import { Agents } from "../src/screens/agents.js";
import { Attention } from "../src/screens/attention.js";
import type { Paging } from "../src/screens/paging.js";
import { Run } from "../src/screens/run.js";
import { Runs } from "../src/screens/runs.js";
import { CASES, casePacket, PACKETS } from "./fixtures.js";

afterEach(cleanup);

function readOf<K extends RowKind>(kind: K, packet: unknown): ReadState<RowData[K]> {
  const read = readPacket(packet, kind);
  if (!read.ok || !read.value.data) throw new Error(`not a full ${kind} packet`);
  return { shown: mergeParts(undefined, read.value.asOf, read.value.revision, read.value.data as RowData[K]) };
}
const restarts: string[] = [];
const paging = (page = 0, id = "list"): Paging => ({
  page,
  newer: page ? () => undefined : undefined,
  older: () => undefined,
  restart: () => void restarts.push(id),
});

function show(kind: RowKind, packet: unknown) {
  switch (kind) {
    case "runs":
      return render(
        <Runs
          status={undefined}
          lists={[{ id: "l", title: "Runs list", read: readOf("runs", packet), paging: paging() }]}
        />,
      );
    case "run":
      return render(<Run read={readOf("run", packet)} />);
    case "attention":
      return render(<Attention read={readOf("attention", packet)} paging={paging()} />);
    case "agents":
      return render(<Agents read={readOf("agents", packet)} />);
  }
}

const ESTIMATES = /%|remaining|left|eta|\$|cost|complete\b/i;

describe("every accepted row case renders", () => {
  // A member's rows relayed by a hub (`member`, 2.158) render as any rows do (#2013).
  const accepted = CASES.filter(
    (c) =>
      ["runs", "run", "attention", "agents"].includes(c.base) && c.decode === "accept" && !c.id.endsWith("-unchanged"),
  );
  it("has cases for each row kind", () => {
    for (const kind of ["runs", "run", "attention", "agents"])
      expect(
        accepted.some((c) => c.base === kind),
        kind,
      ).toBe(true);
  });
  it.each(accepted.map((c) => [c.id, c] as const))("%s", (id, fixture) => {
    show(fixture.base as RowKind, casePacket(id));
    const text = document.body.textContent ?? "";
    expect(screen.getAllByRole("heading", { level: 1 })).toHaveLength(1);
    // A part that is not `ok` says why.
    if (/forbidden|nothing-granted/.test(id)) expect(text).toContain("No access");
    if (/not-measured/.test(id)) expect(text).toContain("Not measured");
    if (/no-source|no-registry|-failed$|-busy$|page-unavailable/.test(id) && !/run-finished/.test(id))
      expect(text).toContain("Unavailable");
    expect(text).not.toMatch(ESTIMATES);
    expect(text).not.toContain("synthetic-ignored");
    // Every run link stays under /dashboard/runs/.
    for (const link of screen.queryAllByRole("link"))
      expect(link.getAttribute("href")).toMatch(/^\/dashboard\/runs(\/[^/?#]+)?$/);
  });
});

describe("Runs", () => {
  it("shows each run's status as glyph and word, its title linking to the run, and what places it", () => {
    show("runs", PACKETS.runs);
    const rows = screen.getAllByRole("listitem");
    expect(rows).toHaveLength(4);
    const first = within(rows[0]!);
    const { glyph, word } = STATUS_PRESENTATION.waiting;
    expect(rows[0]!.textContent).toContain(glyph);
    expect(rows[0]!.textContent).toContain(word);
    const link = first.getByRole("link");
    expect(link.getAttribute("href")).toBe("/dashboard/runs/synthetic-run-waiting");
    expect(link.textContent).toContain("Synthetic waiting example");
    expect(link.querySelector("[title]")!.getAttribute("title")).toBe("synthetic-run-waiting");
    expect(rows[0]!.textContent).toMatch(/synthetic-agent-a.*synthetic-host-a/);
    expect(rows[0]!.textContent).toContain("waits on a person");
    // From its start to the packet's own time: an elapsed time the daemon recorded, never a time left.
    expect(rows[0]!.textContent).toContain("running for 0\u00a0h 30\u00a0min");
    expect(rows[2]!.textContent).toContain("STEP_TIMEOUT");
    expect(rows[2]!.textContent).toContain("ran for 0\u00a0h 4\u00a0min");
  });

  it("says a list is empty only when the daemon says so, and pages by cursor", () => {
    show("runs", casePacket("runs-page-empty"));
    expect(document.body.textContent).toContain("No runs.");
    cleanup();
    show("runs", casePacket("runs-page-truncated"));
    expect(screen.getByRole("navigation", { name: "Runs list pages" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Newer" }).getAttribute("aria-disabled")).toBe("true");
    expect(screen.getByRole("button", { name: "Older" }).getAttribute("aria-disabled")).toBeNull();
  });

  it("goes back to page one when the daemon says the cursors no longer hold", () => {
    restarts.length = 0;
    show("runs", casePacket("runs-restart-required"));
    expect(restarts).toEqual(["list"]);
    expect(document.body.textContent).not.toContain("No runs.");
  });

  it("names the filter in its title", () => {
    render(<Runs status="failed" lists={[{ id: "l", title: "Runs", read: {}, paging: paging() }]} />);
    expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("Runs · failed");
    expect(document.body.textContent).toContain("Reading the runs.");
  });

  it("renders a title made of markup as text", () => {
    const packet = structuredClone(PACKETS.runs) as { data: { runs: { value: { items: { title: string }[] } } } };
    packet.data.runs.value.items[0]!.title = '<img src=x onerror="alert(1)"><script>alert(2)</script>';
    show("runs", packet);
    expect(document.querySelector("img, script")).toBeNull();
    expect(document.body.textContent).toContain("<script>alert(2)</script>");
  });
});

describe("Run", () => {
  it("lists the steps in order with status, attempt, agent, host and times, and what the run waits on", () => {
    show("run", PACKETS.run);
    expect(screen.getByRole("heading", { level: 1 }).textContent).toContain("Synthetic waiting example");
    const steps = within(screen.getByRole("list", { name: "4\u00a0step attempts" })).getAllByRole("listitem");
    expect(steps.map((s) => s.querySelector(".orrery-chip__label")?.textContent)).toEqual([
      "succeeded",
      "failed",
      "succeeded",
      "waiting",
    ]);
    expect(steps[1]!.textContent).toMatch(/attempt 1.*iteration 1.*synthetic-agent-a on synthetic-host-a/);
    expect(steps[1]!.textContent).toContain("AGENT_TIMEOUT");
    expect(steps[2]!.textContent).toContain("attempt 2");
    expect(steps[3]!.textContent).toContain("waits on a person");
    const waits = screen.getByRole("region", { name: "Waiting on a person" });
    expect(waits.textContent).toContain("Answer it in the Orrery app.");
    expect(screen.getByRole("region", { name: "Summary" }).textContent).toMatch(/Waits on.*a person at approve/);
  });

  it("says why when it may not be read, and never shows an empty run", () => {
    render(<Run read={{ problem: "RUN_NOT_FOUND" }} />);
    expect(document.body.textContent).toContain("not on this daemon, or this session cannot see it");
  });

  it("links the parent run under /dashboard/runs/, whatever the id holds", () => {
    const packet = structuredClone(PACKETS.run) as { data: { run: { value: { parentRunId?: string } } } };
    packet.data.run.value.parentRunId = "javascript:alert(1)//../../x?y#z";
    show("run", packet);
    const link = screen.getByRole("link", { name: /Parent run/ });
    expect(link.getAttribute("href")).toBe(`/dashboard/runs/${encodeURIComponent("javascript:alert(1)//../../x?y#z")}`);
    expect(parseRoute(link.getAttribute("href")!, "")).toEqual({
      screen: "run",
      runId: "javascript:alert(1)//../../x?y#z",
    });
  });
});

describe("Attention", () => {
  it("shows the daemon's own count, each item's source, run, step and where to answer", () => {
    show("attention", PACKETS.attention);
    expect(document.body.textContent).toContain("2 asks waiting");
    const items = screen.getAllByRole("listitem");
    expect(items).toHaveLength(3);
    expect(items[0]!.textContent).toMatch(/A gate or an agent's question, open.*at approve/);
    expect(items[0]!.textContent).toContain("Answer it in the Orrery app.");
    expect(items[1]!.textContent).toContain("A tool call held for approval");
    expect(items[2]!.textContent).toContain("Look into it in the Orrery app.");
    expect(within(items[0]!).getByRole("link").getAttribute("href")).toBe("/dashboard/runs/synthetic-run-waiting");
  });

  it("keeps the daemon's count when the page holds fewer rows", () => {
    show("attention", casePacket("attention-page-truncated"));
    expect(document.body.textContent).toContain("140 asks waiting");
  });

  it("says an item from an unknown source only waits, and a lapsed turn takes no answer", () => {
    show("attention", casePacket("attention-unknown-source"));
    expect(screen.getAllByRole("listitem")[0]!.textContent).toContain("does not show in full");
    cleanup();
    show("attention", casePacket("attention-owner-unavailable"));
    expect(screen.getAllByRole("listitem")[1]!.textContent).toContain("has ended");
  });
});

describe("Agents", () => {
  it("shows kind, host, roles, health as glyph and word, last handshake, and live sessions with their run and step", () => {
    show("agents", PACKETS.agents);
    const agents = within(screen.getByRole("list", { name: "4\u00a0agents" })).getAllByRole("listitem");
    expect(agents[0]!.textContent).toMatch(
      /ok.*Synthetic builder.*kind claude.*host synthetic-host-a.*roles build, fix.*last handshake/,
    );
    expect(agents[2]!.textContent).toMatch(/down.*AGENT_SPAWN/);
    expect(agents[3]!.textContent).toContain("no handshake yet");
    const live = screen.getByRole("region", { name: "Live sessions" });
    expect(within(live).getByRole("link").getAttribute("href")).toBe("/dashboard/runs/synthetic-run-running");
    expect(live.textContent).toContain("build");
    expect(screen.getByRole("region", { name: "Agent sessions" }).textContent).toContain("2 of 4");
  });

  it("says no access on the agents for a credential without agents.read", () => {
    show("agents", casePacket("agents-list-forbidden"));
    const list = screen.getByRole("region", { name: "Configured agents" });
    expect(list.textContent).toContain("No access");
    expect(list.textContent).toContain("agents.read");
    expect(within(list).queryByRole("list")).toBeNull();
  });
});

describe("route", () => {
  it("round-trips a run's page and refuses a path that is not one id", () => {
    for (const runId of ["synthetic-run-waiting", "run_01M4M899VKJZRZSBHNDY5M579G", "a b/c?d#e%"])
      expect(parseRoute(href({ screen: "run", runId })!, "")).toEqual({ screen: "run", runId });
    expect(parseRoute("/dashboard/runs/a/b", "")).toEqual({ screen: "overview" });
    expect(parseRoute("/dashboard/runs/%E0%A4%A", "")).toEqual({ screen: "overview" });
    expect(parseRoute(`/dashboard/runs/${"x".repeat(513)}`, "")).toEqual({ screen: "overview" });
  });

  it("neither builds nor reads a run id of dots alone, which a browser would resolve away", () => {
    for (const runId of [".", "..", "...", "....."]) {
      expect(href({ screen: "run", runId })).toBeUndefined();
      expect(parseRoute(`/dashboard/runs/${runId}`, "")).toEqual({ screen: "overview" });
      expect(parseRoute(`/dashboard/runs/${runId}/`, "")).toEqual({ screen: "overview" });
      const encoded = runId.replace(/\./g, "%2E");
      expect(parseRoute(`/dashboard/runs/${encoded}`, "")).toEqual({ screen: "overview" });
      expect(parseRoute(`/dashboard/runs/${encoded.toLowerCase()}`, "")).toEqual({ screen: "overview" });
    }
    // Dots beside anything else are an ordinary id.
    for (const runId of [".a", "a..", "..a.."])
      expect(parseRoute(href({ screen: "run", runId })!, "")).toEqual({ screen: "run", runId });
  });

  it("shows a run whose id cannot be a path without a link", () => {
    const packet = structuredClone(PACKETS.run) as { data: { run: { value: { parentRunId?: string } } } };
    packet.data.run.value.parentRunId = "..";
    show("run", packet);
    expect(screen.queryByRole("link", { name: /Parent run/ })).toBeNull();
    expect(screen.getByRole("region", { name: "Summary" }).textContent).toContain("Parent run");
  });

  it("round-trips a member's screens and the Fleet, and keeps a member's links on that member", () => {
    expect(href({ screen: "fleet" })).toBe("/dashboard/fleet");
    expect(parseRoute("/dashboard/fleet", "")).toEqual({ screen: "fleet" });
    for (const daemon of ["member-a", "build box", "a/b?c#d%", ".a", "a.."]) {
      for (const route of [
        { screen: "runs", daemon },
        { screen: "runs", status: "failed", daemon },
        { screen: "run", runId: "synthetic-run-waiting", daemon },
        { screen: "attention", daemon },
        { screen: "agents", daemon },
      ] as const) {
        const path = href(route)!;
        expect(path.startsWith("/dashboard/daemons/")).toBe(true);
        const [pathname, search] = path.split("?");
        expect(parseRoute(pathname!, search ? `?${search}` : "")).toEqual(route);
      }
    }
    // A member has no overview or fleet of its own on this page, and an unknown screen is none.
    for (const path of [
      "/dashboard/daemons/member-a",
      "/dashboard/daemons/member-a/",
      "/dashboard/daemons/member-a/fleet",
      "/dashboard/daemons/member-a/overview",
      "/dashboard/daemons/member-a/daemons/member-b/runs",
      "/dashboard/daemons/member-a/runs/a/b",
      "/dashboard/daemons//runs",
      "/dashboard/daemons/%E0%A4%A/runs",
      `/dashboard/daemons/${"x".repeat(513)}/runs`,
    ])
      expect(parseRoute(path, ""), path).toEqual({ screen: "overview" });
    // The longest id the contract allows is still a path.
    const longest = "x".repeat(512);
    expect(parseRoute(href({ screen: "agents", daemon: longest })!, "")).toEqual({ screen: "agents", daemon: longest });
  });

  it("neither builds nor reads a member id that is empty, too long or dots alone", () => {
    for (const daemon of ["", "x".repeat(513), ".", "..", "..."]) {
      expect(href({ screen: "runs", daemon }), daemon).toBeUndefined();
      expect(href({ screen: "run", runId: "r", daemon }), daemon).toBeUndefined();
      expect(href({ screen: "agents", daemon }), daemon).toBeUndefined();
    }
    for (const daemon of [".", "..", "..."]) {
      for (const spelled of [daemon, daemon.replace(/\./g, "%2E"), daemon.replace(/\./g, "%2e")]) {
        expect(parseRoute(`/dashboard/daemons/${spelled}/runs`, ""), spelled).toEqual({ screen: "overview" });
        expect(parseRoute(`/dashboard/daemons/${spelled}/runs/r`, ""), spelled).toEqual({ screen: "overview" });
        expect(parseRoute(`/dashboard/daemons/${spelled}/agents/`, ""), spelled).toEqual({ screen: "overview" });
      }
    }
    // A member's run of dots alone is refused as on the hub.
    expect(href({ screen: "run", runId: "..", daemon: "member-a" })).toBeUndefined();
    expect(parseRoute("/dashboard/daemons/member-a/runs/%2E%2E", "")).toEqual({ screen: "overview" });
  });
});
