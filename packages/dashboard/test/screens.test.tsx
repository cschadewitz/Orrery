// @vitest-environment happy-dom
/**
 * #2009: every screen renders from the fixtures in `packages/protocol/fixtures/dashboard-v1/`,
 * including each part in each state. A part that is not `ok` says why and shows no number; a
 * daemon string is text, never markup; every count links to its rows; nothing shows a completion
 * percentage, a time remaining or a cost; every status is a glyph and a word.
 */
import { afterEach, describe, expect, it } from "vitest";
import { cleanup, render, screen, within } from "@testing-library/preact";
import { RUN_STATUSES, STATUS_PRESENTATION } from "@orrery/design";
import { mergeOverview, type ShownOverview } from "../src/controller.js";
import { readPacket, type OverviewData, type SessionPacket } from "../src/read-packet.js";
import { Overview } from "../src/screens/overview.js";
import { SessionCard } from "../src/screens/session.js";
import { NOTICES, SignIn } from "../src/screens/sign-in.js";
import { casePacket, PACKETS } from "./fixtures.js";

afterEach(cleanup);

function overviewOf(packet: unknown): ShownOverview {
  const read = readPacket(packet, "overview");
  if (!read.ok || !read.value.data) throw new Error("not a full overview");
  return mergeOverview(undefined, read.value.asOf, read.value.revision, read.value.data);
}
function sessionOf(packet: unknown): SessionPacket {
  const read = readPacket(packet, "session");
  if (!read.ok) throw new Error("not a session");
  return read.value;
}
const card = (title: string) => screen.getByRole("region", { name: title });

const TITLES = {
  runs: "Runs",
  attention: "Waiting on a person",
  sessions: "Agent sessions",
  agents: "Agents",
  host: "Host",
} as const;
const STATES = { forbidden: "No access", unavailable: "Unavailable", "not-measured": "Not measured" } as const;

describe("Overview", () => {
  it("shows the canonical packet: every status as glyph, word and a count that links to its rows", () => {
    render(<Overview overview={overviewOf(PACKETS.overview)} />);
    expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("Overview");
    const runs = within(card("Runs"));
    const counts = (PACKETS.overview as { data: { runs: { value: { counts: Record<string, number> } } } }).data.runs
      .value.counts;
    for (const status of RUN_STATUSES) {
      const { word, glyph } = STATUS_PRESENTATION[status];
      const link = runs.getByRole("link", { name: `${word} ${counts[status]}` });
      expect(link.getAttribute("href")).toBe(`/dashboard/runs?status=${status}`);
      expect(link.textContent).toContain(glyph);
    }
    expect(runs.getByRole("link", { name: "33 runs in all" }).getAttribute("href")).toBe("/dashboard/runs");
    expect(within(card("Waiting on a person")).getByRole("link").textContent).toBe("2 asks waiting");
    expect(card("Agent sessions").textContent).toContain("3 of 4 in use");
    expect(card("Agent sessions").textContent).toContain("1 queued");
    const agents = within(card("Agents"));
    for (const [health, n] of [
      ["unknown", 1],
      ["ok", 2],
      ["degraded", 0],
      ["down", 1],
    ] as const)
      expect(agents.getByRole("link", { name: `${health} ${n}` }).getAttribute("href")).toBe("/dashboard/agents");
    const host = card("Host").textContent;
    expect(host).toContain("20 % busy");
    expect(host).toMatch(/Memory.*available of/);
    expect(host).toContain("Store disk");
    const daemon = card("Daemon").textContent;
    expect(daemon).toContain("Synthetic build daemon");
    expect(daemon).toContain("2.92");
    expect(daemon).toContain("3 h 0 min");
  });

  for (const [part, title] of Object.entries(TITLES))
    for (const [state, word] of Object.entries(STATES))
      it(`says "${word}" for ${part} ${state}, with no number in its place`, () => {
        render(<Overview overview={overviewOf(casePacket(`${part}-${state}`))} />);
        const text = card(title).textContent;
        expect(text).toContain(word);
        expect(text).not.toMatch(/\d/);
        expect(within(card(title)).queryAllByRole("link")).toEqual([]);
        // The other parts are unchanged.
        for (const [other, otherTitle] of Object.entries(TITLES))
          if (other !== part) expect(card(otherTitle).textContent).not.toMatch(/No access|Not measured|Unavailable/);
      });

  it("says why a part is unavailable, in fixed words", () => {
    render(<Overview overview={overviewOf(casePacket("runs-failed"))} />);
    expect(card("Runs").textContent).toContain("The read failed.");
  });

  it("a credential with no read grant sees only the daemon and its session slots", () => {
    render(<Overview overview={overviewOf(casePacket("everything-withheld"))} />);
    for (const title of ["Runs", "Waiting on a person", "Agents", "Host"])
      expect(card(title).textContent, title).toContain("No access");
    expect(card("Agent sessions").textContent).toContain("3 of 4 in use");
  });

  it("shows an authorised empty store's zeros as real zeros", () => {
    render(<Overview overview={overviewOf(casePacket("zero-counts"))} />);
    expect(within(card("Runs")).getByRole("link", { name: "failed 0" })).toBeTruthy();
  });

  it("says when sessions have no cap, when the daemon has no name, and when it is read-only and draining", () => {
    render(<Overview overview={overviewOf(casePacket("no-session-cap"))} />);
    expect(card("Agent sessions").textContent).toContain("3 in use, no cap");
    cleanup();
    render(<Overview overview={overviewOf(casePacket("no-daemon-name"))} />);
    expect(card("Daemon").textContent).toContain("No name given");
    cleanup();
    render(<Overview overview={overviewOf(casePacket("read-only-draining"))} />);
    expect(card("Daemon").textContent).toMatch(/read-only.*draining/);
  });

  it("says a metric the platform does not supply is not measured, and shows the snapshot's warning", () => {
    render(<Overview overview={overviewOf(casePacket("host-metric-unsupported"))} />);
    const host = card("Host");
    expect(host.textContent).toMatch(/CPUNot measured/);
    expect(within(host).getByRole("list", { name: "Warnings" }).textContent).toBe(
      "Partial data: CPU not measured here.",
    );
  });

  it("names the readings behind a partial-data warning, including ones the panel does not show (#2332)", () => {
    // As on a Linux VM: every reading the panel shows is there, but the daemon's cgroup exposes no
    // CPU limit and the swap rate has only one sample so far.
    const packet = structuredClone(PACKETS.overview) as { data: { host: { value: Record<string, unknown> } } };
    const value = packet.data.host.value;
    value.cpuLimit = { status: "unsupported", source: "linux-cgroup-v2", reason: "unsupported-source" };
    value.swapActivity = { status: "unavailable", source: "linux-proc-vmstat", reason: "warming-up" };
    value.warnings = [
      {
        code: "partial-data",
        metric: "snapshot",
        policy: "advisory-v1",
        basis: "missing-observation",
        threshold: null,
      },
    ];
    render(<Overview overview={overviewOf(packet)} />);
    expect(within(card("Host")).getByRole("list", { name: "Warnings" }).textContent).toBe(
      "Partial data: CPU limit not measured here; Swap activity unknown (warming-up).",
    );
  });

  it("keeps the host readings it had when the daemon is busy, and says they are not current", () => {
    const first = overviewOf(PACKETS.overview);
    const busy = readPacket(casePacket("host-busy"), "overview");
    if (!busy.ok || !busy.value.data) throw new Error("host-busy");
    const merged = mergeOverview(first, "2026-10-04T12:00:07Z", "r2", busy.value.data);
    expect(merged.held).toEqual({ host: first.asOf });
    render(<Overview overview={merged} />);
    expect(card("Host").textContent).toContain("20 % busy");
    expect(card("Host").textContent).toContain("Not current: the daemon was busy");
  });

  it("renders a daemon name made of markup as text", () => {
    const hostile = "<img src=x onerror=alert(1)><script>alert(2)</script><a href=//x>x</a>";
    const shown = overviewOf(PACKETS.overview);
    const data: OverviewData = { ...shown.data, daemon: { ...shown.data.daemon, name: hostile.slice(0, 80) } };
    const { container } = render(<Overview overview={{ ...shown, data }} />);
    expect(card("Daemon").textContent).toContain(hostile.slice(0, 80));
    expect(container.querySelector("img, script, a[href='//x']")).toBeNull();
  });

  it("shows no completion percentage, time remaining or cost", () => {
    const { container } = render(<Overview overview={overviewOf(PACKETS.overview)} />);
    const text = container.textContent;
    expect(text).not.toMatch(/remaining|\bETA\b|complete|progress|cost|\$/i);
    // The one percentage is the CPU's measured utilisation.
    expect(text.match(/%/g)).toHaveLength(1);
    expect(text).toMatch(/% busy/);
  });
});

describe("SessionCard", () => {
  it("says who signed in, what it can see and when it ends", () => {
    render(<SessionCard session={sessionOf(PACKETS.session)} principal="synthetic-viewer-a" />);
    const text = card("This session").textContent;
    expect(text).toContain("synthetic-viewer-a");
    expect(text).toContain("Every run, read only");
    expect(text).toContain("Every workflow");
    expect(text).toContain("When the daemon ends it");
  });

  it("names a scoped credential's workflows and says when the list is partial", () => {
    render(<SessionCard session={sessionOf(casePacket("session-scope-truncated"))} principal="p" />);
    const text = card("This session").textContent;
    expect(text).toContain("synthetic-workflow-1");
    expect(text).toContain("the list is partial");
  });

  it("says a credential that does not expire never does, and an owned-runs scope sees its own", () => {
    render(<SessionCard session={sessionOf(casePacket("session-no-expiry"))} principal="p" />);
    expect(card("This session").textContent).toContain("Never");
    cleanup();
    render(<SessionCard session={sessionOf(casePacket("session-scoped"))} principal="p" />);
    expect(card("This session").textContent).toContain("Only its own runs");
  });
});

describe("SignIn", () => {
  it("is one credential field that is masked, names the daemon, and posts nothing in a URL", () => {
    const sent: string[] = [];
    const { container } = render(<SignIn host="127.0.0.1:6722" busy={false} onSignIn={(c) => sent.push(c)} />);
    expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("Sign in");
    expect(container.textContent).toContain("127.0.0.1:6722");
    const field = screen.getByLabelText<HTMLInputElement>("Credential");
    expect(field.type).toBe("password");
    expect(container.querySelectorAll("input")).toHaveLength(1);
    expect(container.querySelector("form")!.getAttribute("action")).toBeNull();
    field.value = "  orr_synthetic  ";
    screen.getByRole("button", { name: "Sign in" }).click();
    expect(sent).toEqual(["orr_synthetic"]);
    expect(field.value).toBe("");
  });

  it.each(Object.entries(NOTICES))("says why it is back: %s", (notice, text) => {
    render(<SignIn host="h" notice={notice as keyof typeof NOTICES} busy={false} onSignIn={() => {}} />);
    expect(screen.getByText(text)).toBeTruthy();
  });

  it("describes the field with the refusal", () => {
    render(<SignIn host="h" error="refused" busy={false} onSignIn={() => {}} />);
    const field = screen.getByLabelText("Credential");
    expect(field.getAttribute("aria-invalid")).toBe("true");
    const described = field.getAttribute("aria-describedby")!.split(" ");
    expect(document.getElementById(described[0]!)!.textContent).toBe("Sign-in refused. Check the credential.");
  });
});

describe("SignIn focus", () => {
  it("leaves focus alone on arrival, so the first Tab reaches the skip link", () => {
    render(<SignIn host="h" busy={false} onSignIn={() => {}} />);
    expect(document.activeElement).not.toBe(screen.getByLabelText("Credential"));
  });

  it("returns focus to the field after a failed attempt", () => {
    const { rerender } = render(<SignIn host="h" busy={false} onSignIn={() => {}} />);
    rerender(<SignIn host="h" busy onSignIn={() => {}} />);
    rerender(<SignIn host="h" error="refused" busy={false} onSignIn={() => {}} />);
    expect(document.activeElement).toBe(screen.getByLabelText("Credential"));
  });

  it("puts focus on the field when it arrives with a refusal to fix", () => {
    render(<SignIn host="h" error="refused" busy={false} onSignIn={() => {}} />);
    expect(document.activeElement).toBe(screen.getByLabelText("Credential"));
  });
});
