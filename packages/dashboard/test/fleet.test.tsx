// @vitest-environment happy-dom
/**
 * #2013: the Fleet screen and the daemon switcher. The screen renders from the dashboard-v1
 * fixtures for every member state, says each in words with a glyph (never colour alone), dims a
 * stale member's last numbers, and leaves everything that is not current out of the totals,
 * saying how many daemons they cover. Through the page: a hub's sign-in lands on the Fleet, a
 * member's rows are read with `daemon` and stay on that member, a `fleet` invalidation rereads
 * the fleet and that member's rows, a narrowed grant drops every packet held (fleet and member
 * rows included) and Back waits for a fresh read, and a daemon that is not a hub shows none of it.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/preact";
import type { DashboardInvalidatedParams } from "@orrery/protocol";
import { App } from "../src/App.js";
import type { Answer, DashboardClient, WhoAmI } from "../src/client.js";
import { MEMBER_STATES } from "../src/contract.js";
import { mergeParts, type Link as LinkState, type ReadState } from "../src/controller.js";
import type { EventsFollowerOptions } from "../src/events.js";
import { readPacket, type FleetData, type OverviewData } from "../src/read-packet.js";
import { navigate } from "../src/route.js";
import { DaemonLine } from "../src/screens/daemon.js";
import { Fleet, fleetTotals } from "../src/screens/fleet.js";
import { dashboardSource } from "../src/source.js";
import { CASES, casePacket, PACKETS } from "./fixtures.js";

const shown = <D,>(kind: "fleet" | "overview", packet: unknown): ReadState<D> => {
  const read = readPacket(packet, kind);
  if (!read.ok || !read.value.data) throw new Error(`not a full ${kind} packet`);
  return {
    shown: mergeParts(undefined, read.value.asOf, read.value.revision, read.value.data as unknown as D & object),
  };
};
const OVERVIEW = shown<OverviewData>("overview", PACKETS.overview);

function showFleet(packet: unknown, link: LinkState = "live") {
  return render(<Fleet hub overview={OVERVIEW} fleet={shown<FleetData>("fleet", packet)} link={link} />);
}
const text = () => (document.body.textContent ?? "").replace(/\s/g, " ");
const card = (name: string) => screen.getByRole("region", { name: new RegExp(`^${name}`) });
const words = (el: Element) => (el.textContent ?? "").replace(/\s/g, " ");

describe("the Fleet screen", () => {
  afterEach(cleanup);

  it("shows the hub first, then each member with its state in words, its link and its counts", () => {
    showFleet(PACKETS.fleet);
    const cards = within(screen.getByRole("list", { name: /^4\sdaemons$/ })).getAllByRole("region");
    expect(cards.map((c) => c.getAttribute("aria-labelledby"))).toEqual([
      "dash-fleet-hub",
      "dash-fleet-member-0",
      "dash-fleet-member-1",
      "dash-fleet-member-2",
    ]);
    expect(cards[0]!.textContent).toContain("This hub");
    const a = card("Synthetic member A");
    expect(a.textContent).toContain("Current");
    expect(a.textContent).toContain("member-a");
    expect(a.textContent).toContain("Linked over ssh");
    // Its counts link to its own rows, on that member.
    expect(
      within(a)
        .getByRole("link", { name: /\d+\sruns?$/ })
        .getAttribute("href"),
    ).toBe("/dashboard/daemons/member-a/runs");
    expect(
      within(a)
        .getByRole("link", { name: /waiting$/ })
        .getAttribute("href"),
    ).toBe("/dashboard/daemons/member-a/attention");
    expect(within(a).getByRole("link", { name: "Agents" }).getAttribute("href")).toBe(
      "/dashboard/daemons/member-a/agents",
    );
    const b = card("member-b");
    expect(b.textContent).toContain("Last heard");
    expect(b.textContent).toContain("Unreachable.");
    expect(b.textContent).toContain("Linked over the tailnet");
    expect(b.textContent).toContain("Not current: this is what it said then.");
    // Dimmed, never styled as live: its numbers sit in the stale treatment.
    expect(within(b).getByRole("list", { name: "Key counts" }).closest(".orrery-stale-value")).not.toBeNull();
    expect(b.querySelector(".orrery-conn--live")).toBeNull();
    expect(within(a).getByRole("list", { name: "Key counts" }).closest(".orrery-stale-value")).toBeNull();
    const c = card("member-c");
    expect(c.textContent).toContain("Not read yet");
    // A member never read shows no number and no link into rows it has not given.
    expect(within(c).queryByRole("list", { name: "Key counts" })).toBeNull();
    expect(within(c).queryByRole("link")).toBeNull();
  });

  it.each([
    ["fleet-member-refused", "Sign-in refused. Enroll again.", "It refused the hub's credential."],
    ["fleet-member-identity-changed", "This is not the daemon that was enrolled.", "Another workspace answers"],
    ["fleet-member-unsupported", "This daemon does not serve a dashboard yet", "It runs 0.0.0-synthetic-older."],
  ])("says %s in words, with a glyph, and shows none of its numbers", (id, word, why) => {
    showFleet(casePacket(id));
    const c = card("member-c");
    expect(c.textContent).toContain(word);
    expect(c.textContent).toContain(why);
    expect(c.querySelector("[aria-hidden='true']")?.textContent?.trim()).toBeTruthy();
    expect(within(c).queryByRole("list", { name: "Key counts" })).toBeNull();
  });

  it("renders every accepted fleet case, and names every member state it meets", () => {
    const seen = new Set<string>();
    for (const fixture of CASES.filter((c) => c.base === "fleet" && c.decode === "accept")) {
      const packet = casePacket(fixture.id);
      const read = readPacket(packet, "fleet");
      if (!read.ok) throw new Error(fixture.id);
      for (const m of read.value.data.members) seen.add(m.state);
      showFleet(packet);
      expect(screen.getAllByRole("heading", { level: 1 }), fixture.id).toHaveLength(1);
      expect(text()).not.toContain("synthetic-ignored");
      cleanup();
    }
    expect([...seen].sort()).toEqual([...MEMBER_STATES].sort());
  });

  it("totals only the hub and current members, and says how many daemons they cover", () => {
    showFleet(PACKETS.fleet);
    const totals = { textContent: words(screen.getByRole("region", { name: "Totals" })) };
    // The hub and member A are current; B is stale and C is not read yet: 2 of 4.
    expect(totals.textContent).toContain("Over 2 of 4 daemons.");
    expect(totals.textContent).toContain("Left out: 2 daemons not current");
    const fleet = readPacket(PACKETS.fleet, "fleet");
    if (!fleet.ok || !OVERVIEW.shown) throw new Error("fixtures");
    const t = fleetTotals(OVERVIEW.shown.data, fleet.value.data.members);
    const runsOf = (d: OverviewData) => (d.runs.state === "ok" ? d.runs.value.total : 0);
    const a = fleet.value.data.members[0]!.overview!.data;
    expect(t.runs).toEqual({ sum: runsOf(OVERVIEW.shown.data) + runsOf(a), covered: 2 });
    expect(totals.textContent).toContain(`(2 of 4 daemons)`);
  });

  it("leaves the hub out of the totals while the page does not hear it, and dims its card", () => {
    showFleet(PACKETS.fleet, "reconnecting");
    expect(words(screen.getByRole("region", { name: "Totals" }))).toContain("Over 1 of 4 daemons.");
    const hub = screen.getByRole("region", { name: /Synthetic build daemon/ });
    expect(hub.textContent).toContain("Not current");
    expect(hub.querySelector(".orrery-stale-value")).not.toBeNull();
  });

  it("gives a session that may not see members the hub's own card and No access for each other", () => {
    showFleet(casePacket("fleet-forbidden"));
    expect(screen.getByRole("region", { name: /Synthetic build daemon/ }).textContent).toContain("Current");
    for (const id of ["member-a", "member-b"]) {
      const c = card(id);
      expect(c.textContent).toContain("No access");
      expect(c.textContent).toContain("scope is restricted");
      expect(within(c).queryByRole("link")).toBeNull();
    }
    expect(words(screen.getByRole("region", { name: "Totals" }))).toContain("Over 1 of ");
  });

  it("says a member part it cannot read is No access, never zero", () => {
    showFleet(casePacket("fleet-member-section-forbidden"));
    // The host is not on a card; the parts the cards count still show.
    expect(card("Synthetic member A").textContent).toContain("Current");
    showFleet(
      (() => {
        const p = structuredClone(PACKETS.fleet) as any;
        p.data.members[0].overview.data.runs = { state: "forbidden" };
        return p;
      })(),
    );
    const a = screen.getAllByRole("region", { name: /^Synthetic member A/ }).at(-1)!;
    expect(a.textContent).toContain("No access");
    expect(a.textContent).toContain("runs.read");
  });

  it("shows a member's name, id and release without bidirectional or zero-width characters (#2016)", () => {
    const packet = structuredClone(PACKETS.fleet) as {
      data: { members: { id: string; name?: string; release?: string }[] };
    };
    const member = packet.data.members[0]!;
    member.name = "Synthetic\u202E member\u200B Z";
    member.id = "member\u2066-z\u2069";
    member.release = "9.9.9\u200F-synthetic";
    showFleet(packet);
    const z = card("Synthetic member Z");
    const hidden = /[\u061C\u200B-\u200F\u202A-\u202E\u2060-\u2064\u2066-\u2069\uFEFF]/;
    expect(words(z)).not.toMatch(hidden);
    expect(words(z)).toContain("member-z");
    expect(words(z)).toContain("runs 9.9.9-synthetic");
    expect(within(z).getByRole("navigation", { name: "Synthetic member Z: its rows" })).toBeTruthy();
  });

  it("shows an unsupported member's release without bidirectional or zero-width characters (#2016)", () => {
    const packet = casePacket("fleet-member-unsupported") as {
      data: { members: { id: string; name?: string; release?: string }[] };
    };
    const member = packet.data.members[2]!;
    member.name = "Synthetic member Y";
    member.release = "8.8.8\u202E-old\u200B";
    showFleet(packet);
    const y = card("Synthetic member Y");
    expect(words(y)).toContain("It runs 8.8.8-old.");
    expect(words(y)).not.toMatch(/[\u061C\u200B-\u200F\u202A-\u202E\u2060-\u2064\u2066-\u2069\uFEFF]/);
  });

  it("names the member a row screen is on without bidirectional or zero-width characters (#2016)", () => {
    render(<DaemonLine route={{ screen: "runs", daemon: "member\u202E-z\u200B" }} />);
    const line = screen.getByRole("navigation", { name: "Daemon" });
    expect(words(line)).toContain("On member-z, read through this hub.");
  });

  it("says a restart is pending, and what it adds or removes, while the saved members differ (#2331)", () => {
    const packet = (configuredMembers?: string[]) => {
      const base = structuredClone(PACKETS.fleet) as {
        data: { members: { id: string }[]; configuredMembers?: string[] };
      };
      if (configuredMembers) base.data.configuredMembers = configuredMembers;
      return base;
    };
    const ids = packet().data.members.map((m) => m.id);
    showFleet(packet());
    expect(text()).not.toContain("Restart pending");
    cleanup();
    showFleet(packet([...ids.slice(1), "new-box\u202e"]));
    expect(text()).toContain(`it reads the list only when it starts. A restart adds new-box and removes ${ids[0]}.`);
    cleanup();
    showFleet(packet([...ids].reverse()));
    expect(text()).toContain("A restart changes their order.");
    cleanup();
    showFleet(packet([]));
    expect(text()).toContain(`A restart removes ${ids.join(", ")}.`);
    // The same list is not a difference: the contract refuses it, and so does the page.
    expect(readPacket(packet(ids), "fleet")).toMatchObject({ ok: false, path: "data.configuredMembers" });
  });

  it("says why a member that gave no release serves no dashboard (#2252)", () => {
    const packet = structuredClone(PACKETS.fleet) as { data: { members: object[] } };
    packet.data.members = [{ id: "old-box", link: "ssh", state: "unsupported", reason: "no-dashboard" }];
    showFleet(packet);
    expect(words(card("old-box"))).toContain("It runs an earlier release, or its daemon-dashboard flag is off.");
  });

  it("says there is no fleet on a daemon that is not a hub", () => {
    render(<Fleet hub={false} overview={OVERVIEW} fleet={{}} link="live" />);
    expect(text()).toContain("reads no other daemons");
    expect(screen.queryByRole("region", { name: "Totals" })).toBeNull();
  });
});

// ---------------------------------------------------------------------------------------------
// Through the page.

const KIND: Record<string, string> = {
  "dashboard.session": "session",
  "dashboard.overview": "overview",
  "dashboard.runs": "runs",
  "dashboard.run": "run",
  "dashboard.attention": "attention",
  "dashboard.agents": "agents",
  "dashboard.fleet": "fleet",
};

/**
 * A daemon answering from the fixtures, a hub unless `standalone`. A read naming `daemon` gets the
 * canonical packet with that member beside it (or `wrongMember`'s). `narrow()` restricts the
 * session's scope for the same principal: every member is then forbidden. While `hold` is on,
 * every answer waits for `step`.
 */
function hubDaemon({ standalone = false } = {}) {
  let narrowed = false;
  let holding = false;
  let wrongMember: string | undefined;
  const held: (() => void)[] = [];
  const calls: { method: string; params: Record<string, unknown> }[] = [];
  let follower: Omit<EventsFollowerOptions, "fetcher" | "clock"> | undefined;
  let signedIn = false;
  const me: Answer<WhoAmI> = { ok: true, value: { principal: "synthetic-viewer-a" } };
  const answer = (method: string, params: Record<string, unknown>): Answer<unknown> => {
    const kind = KIND[method]!;
    if (standalone && (kind === "fleet" || params.daemon !== undefined))
      return { ok: false, kind: "refused", code: "NOT_SUPPORTED" };
    const packet = structuredClone((PACKETS as Record<string, unknown>)[kind]) as Record<string, any>;
    if (kind === "session") packet.data.role = standalone ? "standalone" : "hub";
    if (narrowed) {
      packet.revision = `synthetic-${kind}-revision-2`;
      if (kind === "session")
        packet.data.scope = { runs: "owned", workflows: ["synthetic-workflow-a"], workflowsCompleteness: "complete" };
      if (kind === "fleet")
        packet.data.members = packet.data.members.map((m: { id: string; link: string }) => ({
          id: m.id,
          link: m.link,
          state: "forbidden",
          reason: "scope-restricted",
        }));
    }
    if (typeof params.daemon === "string") {
      const id = wrongMember ?? params.daemon;
      if (narrowed) {
        packet.member = { id, state: "forbidden", reason: "scope-restricted" };
        for (const part of Object.keys(packet.data)) packet.data[part] = { state: "forbidden" };
      } else packet.member = { id, state: "current", asOf: packet.asOf };
    }
    return { ok: true, value: packet };
  };
  const client: DashboardClient = {
    whoAmI: async () => (signedIn ? me : { ok: false, kind: "signed-out" }),
    signIn: async () => {
      signedIn = true;
      return me;
    },
    signOut: async () => {
      signedIn = false;
      return { ok: true, value: undefined };
    },
    call: async (method, params) => {
      calls.push({ method, params });
      const result = answer(method, params);
      if (holding) await new Promise<void>((done) => held.push(done));
      return result;
    },
    events: (options) => {
      follower = options;
      return { stop: () => undefined };
    },
  };
  return {
    client,
    calls,
    reads: (method: string) => calls.filter((c) => c.method === method),
    narrow: () => void (narrowed = true),
    wrong: (id: string) => void (wrongMember = id),
    hold: (value: boolean) => void (holding = value),
    step: async () => {
      for (const done of held.splice(0)) done();
      await settle();
    },
    open: () => act(() => follower!.onReread()),
    say: (params: DashboardInvalidatedParams) => act(() => follower!.onInvalidated(params)),
  };
}

const tick = (ms: number) =>
  act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
const settle = () => tick(0);
async function signIn() {
  const field = screen.getByLabelText("Credential");
  (field as HTMLInputElement).value = "orr_viewer";
  await act(async () => {
    fireEvent.submit(field.closest("form")!);
  });
  await settle();
}
async function go(to: string) {
  await act(async () => navigate(to));
  await settle();
}
async function back(from: string) {
  await act(async () => {
    history.back();
    await vi.waitFor(() => expect(location.pathname).not.toBe(from));
  });
  await settle();
}
const main = () => (document.querySelector("main")!.textContent ?? "").replace(/\s/g, " ");
const nav = () => screen.getByRole("navigation", { name: "Dashboard" });

describe("the Fleet through the page", () => {
  beforeEach(() => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
    vi.setSystemTime(Date.UTC(2026, 9, 4, 12, 0, 6));
    history.replaceState(null, "", "/dashboard/");
  });
  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  it("lands a hub's sign-in on the Fleet, and leads the navigation with it", async () => {
    const daemon = hubDaemon();
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await settle();
    await signIn();
    await settle();
    expect(location.pathname).toBe("/dashboard/fleet");
    expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("Fleet");
    expect(
      within(nav())
        .getAllByRole("link")
        .map((l) => l.textContent),
    ).toEqual(["Fleet", "Overview", "Runs", "Attention", "Agents"]);
    expect(within(nav()).getByRole("link", { name: "Fleet" }).getAttribute("aria-current")).toBe("page");
    expect(daemon.reads("dashboard.fleet").map((c) => c.params)).toEqual([{}]);
    // The Overview is still this hub's own, a click away.
    await go("/dashboard/");
    expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("Overview");
  });

  it("reads a member's rows with daemon, says which daemon, and keeps its links on that member", async () => {
    const daemon = hubDaemon();
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await settle();
    await signIn();
    await settle();
    await act(async () => card("Synthetic member A").querySelector<HTMLAnchorElement>("a[href$='/runs']")!.click());
    await settle();
    expect(location.pathname).toBe("/dashboard/daemons/member-a/runs");
    expect(document.activeElement?.id).toBe("main");
    expect(daemon.reads("dashboard.runs").every((c) => c.params.daemon === "member-a")).toBe(true);
    expect(daemon.reads("dashboard.runs").length).toBeGreaterThan(0);
    const line = screen.getByRole("navigation", { name: "Daemon" });
    expect(line.textContent).toContain("member-a");
    expect(within(line).getByRole("link", { name: "This hub" }).getAttribute("href")).toBe("/dashboard/runs");
    expect(within(line).getByRole("link", { name: "Every daemon" }).getAttribute("href")).toBe("/dashboard/fleet");
    // A run on the member links to the member's run page.
    const runLink = within(screen.getByRole("main"))
      .getAllByRole("link")
      .find((a) => a.getAttribute("href")?.includes("/runs/"))!;
    expect(runLink.getAttribute("href")).toMatch(/^\/dashboard\/daemons\/member-a\/runs\/[^/]+$/);
    await act(async () => runLink.click());
    await settle();
    expect(daemon.reads("dashboard.run").at(-1)!.params).toMatchObject({ daemon: "member-a" });
    // The Fleet is the current nav item for a member's screens.
    expect(within(nav()).getByRole("link", { name: "Fleet" }).getAttribute("aria-current")).toBe("page");
  });

  it("shows nothing of a packet that says it is another member's", async () => {
    const daemon = hubDaemon();
    daemon.wrong("member-b");
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await settle();
    await signIn();
    await go("/dashboard/daemons/member-a/agents");
    expect(main()).toContain("refused (member)");
    expect(main()).not.toContain("Configured agents");
  });

  it("rereads the fleet and the named member's rows on a fleet invalidation, and nothing of another's", async () => {
    const daemon = hubDaemon();
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await settle();
    await signIn();
    await daemon.open();
    await settle();
    await go("/dashboard/daemons/member-a/attention");
    const attention = daemon.reads("dashboard.attention").length;
    await daemon.say({ collection: "fleet", daemon: "member-b", reason: "changed" });
    await settle();
    expect(daemon.reads("dashboard.attention")).toHaveLength(attention);
    // The hub's own attention changing names nothing of the member's.
    await daemon.say({ collection: "attention", reason: "changed" });
    await settle();
    expect(daemon.reads("dashboard.attention")).toHaveLength(attention);
    await daemon.say({ collection: "fleet", daemon: "member-a", reason: "changed" });
    await settle();
    expect(daemon.reads("dashboard.attention")).toHaveLength(attention + 1);
    expect(daemon.reads("dashboard.attention").at(-1)!.params).toEqual({
      daemon: "member-a",
      since: "synthetic-attention-revision-1",
    });
    await go("/dashboard/fleet");
    const fleets = daemon.reads("dashboard.fleet").length;
    await daemon.say({ collection: "fleet", daemon: "member-c", reason: "changed" });
    await settle();
    // The fleet is reread in full: it takes no `since`.
    expect(
      daemon
        .reads("dashboard.fleet")
        .slice(fleets)
        .map((c) => c.params),
    ).toEqual([{}]);
  });

  it("drops the fleet and member rows when the grants narrow, and Back waits for a fresh read", async () => {
    const daemon = hubDaemon();
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await settle();
    await signIn();
    await daemon.open();
    await settle();
    expect(card("Synthetic member A").textContent).toContain("Current");
    await go("/dashboard/daemons/member-a/attention");
    expect(main()).toContain("Synthetic waiting example");

    daemon.hold(true);
    daemon.narrow();
    await daemon.say({ collection: "session", reason: "grant-changed" });
    await settle();
    // Dropped at once: nothing read under the old grants stays on screen.
    expect(main()).toContain("Reading what waits.");
    expect(main()).not.toContain("Synthetic waiting example");
    while (main().includes("Reading what waits.")) await daemon.step();
    expect(main()).toContain("No access");
    expect(main()).not.toContain("Synthetic waiting example");
    const member = daemon.reads("dashboard.attention").at(-1)!.params;
    expect(member).toEqual({ daemon: "member-a" });

    // Back to the Fleet: it shows only once read again, and then every member as No access.
    await back("/dashboard/daemons/member-a/attention");
    expect(location.pathname).toBe("/dashboard/fleet");
    expect(main()).toContain("Reading the fleet.");
    expect(main()).not.toContain("Synthetic member A");
    while (main().includes("Reading the fleet.")) await daemon.step();
    expect(card("member-a").textContent).toContain("No access");
    expect(main()).not.toContain("Last heard");
  });

  it("shows none of it on a daemon that is not a hub, and asks it nothing about members", async () => {
    const daemon = hubDaemon({ standalone: true });
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await settle();
    await signIn();
    expect(location.pathname).toBe("/dashboard/");
    expect(within(nav()).queryByRole("link", { name: "Fleet" })).toBeNull();
    await go("/dashboard/agents");
    expect(screen.queryByRole("navigation", { name: "Daemon" })).toBeNull();
    await go("/dashboard/fleet");
    expect(main()).toContain("reads no other daemons");
    await go("/dashboard/daemons/member-a/runs");
    expect(main()).toContain("shows only its own");
    await tick(5_000);
    expect(daemon.reads("dashboard.fleet")).toEqual([]);
    expect(daemon.calls.filter((c) => c.params.daemon !== undefined)).toEqual([]);
  });
});
