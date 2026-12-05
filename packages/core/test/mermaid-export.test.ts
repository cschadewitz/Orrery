/**
 * Labels and conditions in an exported Mermaid diagram are text (#1315). Each fixture is exported, read back with a
 * strict reader of the lines the exporters write, and must give the same nodes, edges and texts it was made from.
 */
import { describe, expect, it } from "vitest";
import { planToMermaid, toMermaid, type WorkflowGraph } from "@orrery/core";

/** What a Mermaid renderer shows for a quoted string's inside: entity codes decoded, `<br/>` a line break. */
function decode(inside: string): string {
  const withoutBreaks = inside.split("<br/>");
  for (const part of withoutBreaks) {
    // Nothing that Mermaid or HTML could read as syntax: no quote, backtick, angle bracket or stray `#`.
    expect(part.replace(/#\d+;/g, "")).not.toMatch(/["`<>|;%&#]/);
  }
  return withoutBreaks.map((p) => p.replace(/#(\d+);/g, (_, n: string) => String.fromCodePoint(Number(n)))).join("\n");
}

const ID = "[A-Za-z0-9_]+(?:-[A-Za-z0-9_]+)*";
const STR = '"([^"]*)"';
const NODE = new RegExp(
  `^  (${ID})(?:\\(\\(${STR}\\)\\)|\\(\\(\\(${STR}\\)\\)\\)|\\{${STR}\\}|\\[\\[${STR}\\]\\]|\\[${STR}\\])$`,
);
const EDGE = new RegExp(`^  (${ID}) -->(?:\\|${STR}\\|)? (${ID})$`);

/** A strict reader of a `toMermaid` diagram: every line is a header, a node or an edge, and nothing else. */
function read(diagram: string) {
  const nodes = new Map<string, string>();
  const edges: { from: string; to: string; text?: string }[] = [];
  const lines = diagram.split("\n");
  let i = 0;
  let title: string | undefined;
  if (lines[0] === "---") {
    title = lines[1]!.replace(/^title: /, "");
    expect(lines[2]).toBe("---");
    i = 3;
  }
  expect(lines[i]).toBe("flowchart TD");
  for (const line of lines.slice(i + 1)) {
    const node = NODE.exec(line);
    if (node) {
      const text = node.slice(2).find((t) => t !== undefined)!;
      expect(nodes.has(node[1]!)).toBe(false);
      nodes.set(node[1]!, decode(text));
      continue;
    }
    const edge = EDGE.exec(line);
    expect(edge, `not a node or an edge: ${line}`).not.toBeNull();
    edges.push({ from: edge![1]!, to: edge![3]!, ...(edge![2] !== undefined ? { text: decode(edge![2]) } : {}) });
  }
  return { title, nodes, edges };
}

const graph = (nodes: Record<string, { type: string; name?: string }>, edges: WorkflowGraph["edges"]) =>
  ({ start: "start", nodes, edges }) as unknown as WorkflowGraph;

const FIXTURES: Record<string, string> = {
  normal: "Review verdict",
  punctuation: "Deploy: open PR / ship (fast) [x] {y} -> a --> b; c | d & e % f",
  quoting: `He said "ship it" and 'go', then \`run\` #1 #quot; #35;`,
  markup: "<b>bold</b> <img src=x onerror=alert(1)> %% comment",
  multiline: "first line\nsecond line\r\nthird",
  unicode: "Überprüfung 審査 ✓ — done",
};

describe("Mermaid export (#1315)", () => {
  for (const [kind, text] of Object.entries(FIXTURES))
    it(`keeps ${kind} labels and conditions as text`, () => {
      const out = toMermaid(
        graph(
          {
            start: { type: "start" },
            check: { type: "decision", name: text },
            work: { type: "agent", name: text },
            done: { type: "end", name: text },
          },
          [
            { from: "start", to: "check" },
            { from: "check", to: "work", label: text },
            { from: "check", to: "done", when: text },
            { from: "work", to: "done" },
          ],
        ),
      );
      const { nodes, edges } = read(out);
      expect([...nodes]).toEqual([
        ["start", "start"],
        ["check", text.replace(/\r\n/g, "\n")],
        ["work", text.replace(/\r\n/g, "\n")],
        ["done", text.replace(/\r\n/g, "\n")],
      ]);
      expect(edges).toEqual([
        { from: "start", to: "check" },
        { from: "check", to: "work", text: text.replace(/\r\n/g, "\n") },
        { from: "check", to: "done", text: text.replace(/\r\n/g, "\n") },
        { from: "work", to: "done" },
      ]);
    });

  it("keeps a plain diagram as it was, quoted", () => {
    const out = toMermaid(
      graph({ start: { type: "start" }, "spec-gate": { type: "gate", name: "Approve spec" } }, [
        { from: "start", to: "spec-gate", when: "choice == 'approve'" },
      ]),
      "AI-native SDLC loop",
    );
    expect(out).toBe(
      [
        "---",
        "title: AI-native SDLC loop",
        "---",
        "flowchart TD",
        '  start(("start"))',
        '  spec-gate{"Approve spec"}',
        `  start -->|"choice == 'approve'"| spec-gate`,
      ].join("\n"),
    );
  });

  it("gives node ids Mermaid reads as syntax a stand-in, and keeps the edges between the same nodes", () => {
    const out = toMermaid(
      graph(
        {
          start: { type: "start" },
          end: { type: "end" },
          "o-ring": { type: "agent" },
          "a--b": { type: "agent" },
          end_n: { type: "agent" },
          subgraph: { type: "agent" },
        },
        [
          { from: "start", to: "o-ring" },
          { from: "o-ring", to: "a--b" },
          { from: "a--b", to: "end_n" },
          { from: "end_n", to: "subgraph" },
          { from: "subgraph", to: "end" },
        ],
      ),
    );
    const { nodes, edges } = read(out);
    // The names still say what the person wrote.
    expect([...nodes.values()]).toEqual(["start", "end", "o-ring", "a--b", "end_n", "subgraph"]);
    const ids = [...nodes.keys()];
    expect(new Set(ids).size).toBe(6);
    // A plain id is kept; a stand-in never takes an id a node already has.
    expect(ids[0]).toBe("start");
    expect(ids[4]).toBe("end_n");
    for (const id of [ids[1], ids[2], ids[3], ids[5]]) expect(id).not.toMatch(/^(end|subgraph|o-ring|a--b|end_n)$/i);
    expect(edges.map((e) => [ids.indexOf(e.from), ids.indexOf(e.to)])).toEqual([
      [0, 2],
      [2, 3],
      [3, 4],
      [4, 5],
      [5, 1],
    ]);
  });

  it("quotes a title that is not plain text, on one line", () => {
    const out = toMermaid(graph({ start: { type: "start" } }, []), 'Plan: "fast"\n# done');
    expect(read(out).title).toBe(JSON.stringify('Plan: "fast" # done'));
  });

  it("writes plan labels the same way", () => {
    const md = planToMermaid({
      items: [],
      dependencies: [],
      title: "x: y",
    });
    expect(md.split("\n")[1]).toBe('title: "x: y"');
  });
});

describe("Mermaid titles on one line (#1315 review)", () => {
  const title = (t: string) => toMermaid(graph({}, []), t);
  it.each([
    ["a\nb", "title: a b"],
    ["a \t\n\t b", "title: a b"],
    ["a\r\nb\rc", "title: a b c"],
    ["a\n\n\nb", "title: a b"],
    ["a  b", "title: a  b"],
    ["\n a", 'title: " a"'],
  ])("%j is written as %j", (input, expected) => {
    expect(title(input).split("\n")[1]).toBe(expected);
  });

  it("does linear work on long runs of whitespace", () => {
    const started = performance.now();
    title(`a${" ".repeat(200_000)}b`);
    title(`a${" \n".repeat(100_000)}b`);
    expect(performance.now() - started).toBeLessThan(2_000);
  });
});
