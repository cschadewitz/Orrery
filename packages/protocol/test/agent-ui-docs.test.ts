/**
 * `docs/AGENT-UI.md` and the mobile handoff note are held to the registries (#1978).
 *
 * The page's tables are made by `fixtures/agent-ui-docs.ts` from `UI_COMPONENTS`,
 * `UI_DATA_SOURCES`, `UI_LIMITS` and their neighbours. This fails when a table is not what
 * the registries make now, so a kind, a source, a field or a limit cannot change without the
 * page; `ORRERY_WRITE_FIXTURES=1` rewrites the page instead. The handoff note beside the
 * fixtures is prose, so it is held to less: it must say something about every kind and every
 * source, by name.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import {
  UI_COMPONENT_KINDS,
  UI_DATA_SOURCES,
  UI_DATA_SOURCE_IDS,
  UI_FIELD_TYPES,
  UI_LIMITS,
  UI_METHODS,
  validateUiSpec,
} from "@orrery/protocol";
import { UI_DOC_BLOCKS, applyUiDocBlocks, uiDocBlockIn, uiDocBlocks, uiDocMarker } from "./fixtures/agent-ui-docs.js";

const path = (relative: string) => fileURLToPath(new URL(`../../../${relative}`, import.meta.url));
const PAGE = path("docs/AGENT-UI.md");
const MOBILE = path("packages/protocol/fixtures/agent-ui-v1/MOBILE.md");

/** The rows of the first Markdown table under `heading`, as their first cell without backticks. */
function firstCells(markdown: string, heading: string): string[] {
  const from = markdown.indexOf(`\n${heading}\n`);
  if (from < 0) throw new Error(`no heading "${heading}"`);
  const rest = markdown.slice(from + heading.length + 2);
  const next = rest.search(/\n#{1,6} /u);
  return (next < 0 ? rest : rest.slice(0, next))
    .split("\n")
    .filter((line) => line.startsWith("| `"))
    .map((line) => line.split("|")[1]!.trim().replace(/`/gu, ""));
}

describe("docs/AGENT-UI.md", () => {
  if (process.env.ORRERY_WRITE_FIXTURES === "1") writeFileSync(PAGE, applyUiDocBlocks(readFileSync(PAGE, "utf8")));
  const page = readFileSync(PAGE, "utf8");

  it.each(UI_DOC_BLOCKS)("holds the %s block exactly as the registries make it", (block) => {
    expect(page).toContain(uiDocMarker(block, "start"));
    expect(page).toContain(uiDocMarker(block, "end"));
    // ORRERY_WRITE_FIXTURES=1 rewrites the page when a registry changed on purpose.
    expect(uiDocBlockIn(page, block)).toBe(uiDocBlocks()[block]);
  });

  it("is unchanged by the generator, so nothing generated sits outside a block", () => {
    expect(applyUiDocBlocks(page)).toBe(page);
  });

  it("has a row for every kind, source, field, limit and method the registries hold", () => {
    const blocks = uiDocBlocks();
    for (const kind of UI_COMPONENT_KINDS) expect(blocks.components).toContain(`| \`${kind}\` |`);
    for (const id of UI_DATA_SOURCE_IDS) {
      expect(blocks.sources).toContain(`| \`${id}\` |`);
      for (const [shape, of] of Object.entries(UI_DATA_SOURCES[id].shapes))
        for (const field of Object.keys(of.fields))
          expect(blocks.fields).toContain(`| \`${id}\` | \`${shape}\` | \`${field}\` |`);
    }
    for (const type of UI_FIELD_TYPES) expect(blocks["field-types"]).toContain(`| \`${type}\` |`);
    for (const [limit, value] of Object.entries(UI_LIMITS))
      expect(blocks.limits).toMatch(new RegExp(`\\| \`${limit}\` \\| ${value}[ |]`, "u"));
    for (const method of UI_METHODS) expect(blocks.grants).toContain(`\`${method}\``);
  });

  it("shows only example specs this build accepts without advice", () => {
    const examples = [...page.matchAll(/```json\n([\s\S]*?)```/gu)].map((match) => JSON.parse(match[1]!) as unknown);
    expect(examples.length).toBeGreaterThan(0);
    for (const example of examples) expect(validateUiSpec(example)).toMatchObject({ ok: true, warnings: [] });
  });
});

describe("the mobile handoff note", () => {
  const note = readFileSync(MOBILE, "utf8");

  it("says what a phone does with every component kind, and with no kind the catalog lacks", () => {
    expect(firstCells(note, "## Components").sort()).toEqual([...UI_COMPONENT_KINDS].sort());
  });

  it("says what a device projection does with every data source, and with no other", () => {
    expect(firstCells(note, "## Data sources").sort()).toEqual([...UI_DATA_SOURCE_IDS].sort());
  });

  it("names only fields its source declares", () => {
    for (const line of note.split("\n").filter((row) => row.startsWith("| `"))) {
      const id = line.split("|")[1]!.trim().replace(/`/gu, "");
      if (!Object.hasOwn(UI_DATA_SOURCES, id)) continue;
      const source = UI_DATA_SOURCES[id as keyof typeof UI_DATA_SOURCES];
      const declared = new Set(Object.values(source.shapes).flatMap((shape) => Object.keys(shape.fields)));
      const withheld = line.split("|")[3]!;
      for (const [, field] of withheld.matchAll(/`([A-Za-z]+)`/gu)) expect(declared, `${id}.${field}`).toContain(field);
    }
  });
});
