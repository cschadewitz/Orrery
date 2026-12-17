// @vitest-environment happy-dom
/**
 * #2016: text the daemon sends is shown as text, and without the characters that reorder or hide
 * it. Markup and script canaries in a run title, a workflow name and an agent name stay text
 * nodes; bidirectional overrides, isolates and zero-width characters are removed from what a
 * screen shows (the design's "Rendering" rule). Synthetic fixtures only.
 */
import { afterEach, describe, expect, it } from "vitest";
import { cleanup, render, screen } from "@testing-library/preact";
import { mergeParts, type ReadState } from "../src/controller.js";
import { readPacket, type RowData, type RowKind } from "../src/read-packet.js";
import { Agents } from "../src/screens/agents.js";
import { Run } from "../src/screens/run.js";
import { Runs } from "../src/screens/runs.js";
import { Shell } from "../src/Shell.js";
import { dashboardSource } from "../src/source.js";
import { plain } from "../src/words.js";
import { PACKETS } from "./fixtures.js";

afterEach(cleanup);

const MARKUP = '<img src=x onerror="alert(1)"><script>alert(2)</script>';
/** A right-to-left override that turns `exe.txt` around, a zero-width space and an isolate. */
const BIDI = "invoice\u202Etxt.exe\u200B\u2066x\u2069\uFEFF";

function readOf<K extends RowKind>(kind: K, packet: unknown): ReadState<RowData[K]> {
  const read = readPacket(packet, kind);
  if (!read.ok || !read.value.data) throw new Error(`not a full ${kind} packet: ${JSON.stringify(read)}`);
  return { shown: mergeParts(undefined, read.value.asOf, read.value.revision, read.value.data as RowData[K]) };
}

const paging = () => ({ page: 0, newer: undefined, older: () => undefined, restart: () => undefined });

type RunsPacket = { data: { runs: { value: { items: { title: string; workflowId: string }[] } } } };
type AgentsPacket = { data: { agents: { value: { items: { name?: string }[] } } } };

const hidden = /[\u061C\u200B-\u200F\u202A-\u202E\u2060-\u2064\u2066-\u2069\uFEFF]/;

describe("plain", () => {
  it("removes every bidirectional control and zero-width character, and nothing else", () => {
    for (const code of [
      0x061c, 0x200b, 0x200c, 0x200d, 0x200e, 0x200f, 0x202a, 0x202b, 0x202c, 0x202d, 0x202e, 0x2060, 0x2061, 0x2062,
      0x2063, 0x2064, 0x2066, 0x2067, 0x2068, 0x2069, 0xfeff,
    ])
      expect(plain(`a${String.fromCharCode(code)}b`), code.toString(16)).toBe("ab");
    expect(plain(BIDI)).toBe("invoicetxt.exex");
    // Markup, other scripts and ordinary punctuation are text and stay as they are.
    for (const text of [MARKUP, "Überprüfung — 検証 · مراجعة", "a\u00A0b", "tab\there"]) expect(plain(text)).toBe(text);
  });
});

describe("a screen shows names as text", () => {
  it("keeps markup in a run title and a workflow name as text, without controls", () => {
    const packet = structuredClone(PACKETS.runs) as RunsPacket;
    packet.data.runs.value.items[0]!.title = `${MARKUP}${BIDI}`;
    packet.data.runs.value.items[0]!.workflowId = `wf${BIDI}${MARKUP}`;
    render(
      <Runs status={undefined} lists={[{ id: "l", title: "Runs", read: readOf("runs", packet), paging: paging() }]} />,
    );
    expect(document.querySelector("img, script")).toBeNull();
    const text = document.body.textContent ?? "";
    expect(text).toContain(`${MARKUP}invoicetxt.exex`);
    expect(text).toContain(`wfinvoicetxt.exex${MARKUP}`);
    expect(text).not.toMatch(hidden);
  });

  it("strips the controls from a run's own title and workflow", () => {
    const packet = structuredClone(PACKETS.run) as { data: { run: { value: { title: string; workflowId: string } } } };
    packet.data.run.value.title = `Deploy${BIDI}`;
    packet.data.run.value.workflowId = `ship${BIDI}`;
    render(<Run read={readOf("run", packet)} />);
    const text = document.body.textContent ?? "";
    expect(text).toContain("Deployinvoicetxt.exex");
    expect(text).toContain("shipinvoicetxt.exex");
    expect(text).not.toMatch(hidden);
  });

  it("keeps markup in an agent name as text, without controls", () => {
    const packet = structuredClone(PACKETS.agents) as AgentsPacket;
    packet.data.agents.value.items[0]!.name = `${MARKUP}${BIDI}`;
    render(<Agents read={readOf("agents", packet)} />);
    expect(document.querySelector("img, script")).toBeNull();
    const text = document.body.textContent ?? "";
    expect(text).toContain(`${MARKUP}invoicetxt.exex`);
    expect(text).not.toMatch(hidden);
  });

  it("strips the controls from the daemon name in the signed-in header", () => {
    render(
      <Shell
        source={dashboardSource(null)}
        signedIn={{ route: { screen: "runs" }, daemonName: `build-host${BIDI}`, connection: null, onSignOut: () => {} }}
      />,
    );
    const name = screen.getByRole("banner").querySelector(".orrery-dashboard__meta");
    expect(name?.textContent).toBe("build-hostinvoicetxt.exex");
    expect(name?.getAttribute("title")).toBe("build-hostinvoicetxt.exex");
  });

  it("shows no header name when the daemon's name is only controls", () => {
    render(
      <Shell
        source={dashboardSource(null)}
        signedIn={{ route: { screen: "runs" }, daemonName: "\u202E\u200B", connection: null, onSignOut: () => {} }}
      />,
    );
    expect(screen.getByRole("banner").querySelector(".orrery-dashboard__meta")).toBeNull();
  });
});
