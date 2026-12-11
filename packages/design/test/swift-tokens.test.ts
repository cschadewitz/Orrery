/**
 * The phone's token file (apps/ios/OrreryKit/Sources/OrreryDesign/Tokens.swift), built by
 * build-swift-tokens.js: every type style says which Dynamic Type style it scales with, every
 * token name makes a Swift identifier, and the eight run statuses arrive with glyph and word.
 */
import { describe, test } from "vitest";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { buildSwift, DYNAMIC_TYPE_STYLES, swiftName } from "../build-swift-tokens.js";

const design = join(dirname(fileURLToPath(import.meta.url)), "..");
const T = JSON.parse(readFileSync(join(design, "tokens.json"), "utf8")) as {
  type: { groups: { styles: { name: string; dynamicType?: string }[] }[] };
};
const S = JSON.parse(readFileSync(join(design, "semantics.json"), "utf8")) as {
  runStatus: Record<string, { word: string; glyph: string }>;
};

describe("Swift tokens", () => {
  test("names become Swift identifiers", () => {
    assert.equal(swiftName("space-0-5"), "space0_5");
    assert.equal(swiftName("space-12"), "space12");
    assert.equal(swiftName("on-accent"), "onAccent");
    assert.equal(swiftName("no-results"), "noResults");
  });

  test("every type style names a Dynamic Type style", () => {
    for (const style of T.type.groups.flatMap((g) => g.styles)) {
      assert.ok(
        DYNAMIC_TYPE_STYLES.includes(style.dynamicType ?? ""),
        `${style.name} has dynamicType ${style.dynamicType}`,
      );
    }
  });

  test("every run status arrives with its glyph and word", () => {
    const swift = buildSwift(T, S);
    for (const [status, { word, glyph }] of Object.entries(S.runStatus)) {
      assert.ok(swift.includes(`case .${status}: "${word}"`), `${status} word`);
      assert.ok(swift.includes(`case .${status}: "${glyph}"`), `${status} glyph`);
    }
  });

  test("a type style without dynamicType fails the build", () => {
    const broken = structuredClone(T);
    delete broken.type.groups[0]!.styles[0]!.dynamicType;
    assert.throws(() => buildSwift(broken, S), /needs a dynamicType/);
  });
});
