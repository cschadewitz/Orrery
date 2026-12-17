/**
 * #2008: `scripts/embed.js`, which folds the Vite build into `@orrery/dashboard/embedded`, and the
 * module it wrote when the package has been built (`pnpm run build`; CI builds before it tests):
 * the serving policy it holds the build to, the module's shape, and the size budget.
 */
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { afterEach, describe, expect, it } from "vitest";
// @ts-expect-error -- plain JavaScript run by `pnpm run build`; it has no declaration file.
import * as embedScript from "../scripts/embed.js";

interface File {
  path: string;
  bytes: Buffer;
}
const { CONTENT_TYPES, EMBEDDED_BUDGET_BYTES, checkBudget, embed, policyViolations, renderModule } = embedScript as {
  CONTENT_TYPES: Record<string, string>;
  EMBEDDED_BUDGET_BYTES: number;
  checkBudget: (bytes: number, budget?: number) => void;
  embed: (options: { web: string; out: string; budget?: number }) => { files: number; raw: number; bytes: number };
  policyViolations: (files: File[]) => string[];
  renderModule: (files: File[]) => string;
};
type Embedded = typeof import("../embedded.js");

const built = fileURLToPath(new URL("../dist/embedded.js", import.meta.url));
const SHELL =
  '<!doctype html><html><head><script type="module" crossorigin src="/dashboard/assets/index-AbCdEf12.js"></script>' +
  '<link rel="stylesheet" href="/dashboard/assets/index-0123abcd.css"></head><body class="orrery"><div id="root"></div></body></html>';
const good = (): File[] => [
  { path: "index.html", bytes: Buffer.from(SHELL) },
  { path: "assets/index-AbCdEf12.js", bytes: Buffer.from("console.log(1)") },
  {
    path: "assets/index-0123abcd.css",
    bytes: Buffer.from(".a{font-family:x;src:url(/dashboard/assets/f-00000000.woff2)}"),
  },
  { path: "assets/f-00000000.woff2", bytes: Buffer.from([0, 1, 2, 255]) },
];
const with_ = (path: string, text: string) => [
  ...good().filter((f) => f.path !== path),
  { path, bytes: Buffer.from(text) },
];

let temp: string | undefined;
afterEach(() => {
  if (temp) rmSync(temp, { recursive: true, force: true });
  temp = undefined;
});

/** Import generated module source from a file, as the CLI imports the real one. */
async function load(source: string): Promise<Embedded> {
  temp = mkdtempSync(join(tmpdir(), "orrery-dashboard-embed-"));
  const file = join(temp, "embedded.js");
  writeFileSync(file, source);
  return (await import(pathToFileURL(file).href)) as Embedded;
}

describe("policyViolations", () => {
  it("passes a build that keeps the served policy", () => {
    expect(policyViolations(good())).toEqual([]);
  });

  it.each([
    ["an inline script", with_("index.html", "<script>alert(1)</script>"), /inline script/],
    ["an inline module script", with_("index.html", '<script type="module">import "x"</script>'), /inline script/],
    ["a <style> element", with_("index.html", "<style>a{}</style>"), /<style>/],
    ["a style attribute", with_("index.html", '<div style="color:red"></div>'), /style attribute/],
    ["an inline handler", with_("index.html", '<body onload="go()"></body>'), /event handler/],
    [
      "a script from another origin",
      with_("index.html", '<script src="https://cdn.example/x.js"></script>'),
      /outside/,
    ],
    ["a relative asset", with_("index.html", '<link rel="stylesheet" href="./assets/a-00000000.css">'), /outside/],
    ["a stylesheet @import", with_("assets/index-0123abcd.css", "@import url(x.css);"), /@import/],
    [
      "a font from another origin",
      with_("assets/index-0123abcd.css", "a{src:url(https://fonts.example/f.woff2)}"),
      /another origin/,
    ],
    [
      "a protocol-relative URL",
      with_("assets/index-0123abcd.css", "a{src:url(//fonts.example/f.woff2)}"),
      /another origin/,
    ],
    ["eval", with_("assets/index-AbCdEf12.js", "eval('1')"), /eval/],
    ["a file with no hash", [...good(), { path: "assets/app.js", bytes: Buffer.from("") }], /content-hashed/],
    ["a file outside assets/", [...good(), { path: "favicon-00000000.png", bytes: Buffer.from("") }], /content-hashed/],
    ["an unknown file type", [...good(), { path: "assets/x-00000000.map", bytes: Buffer.from("") }], /no content type/],
    ["no shell", good().filter((f) => f.path !== "index.html"), /no index.html/],
  ])("refuses %s", (_, files, reason) => {
    expect(policyViolations(files).join("\n")).toMatch(reason);
  });

  it("ignores what an HTML comment says", () => {
    expect(policyViolations(with_("index.html", `<!-- <script>x</script> style="a" -->${SHELL}`))).toEqual([]);
  });
});

describe("renderModule", () => {
  it("maps each path to its bytes, content type and SHA-256, and nothing else", async () => {
    const files = good();
    const { assets, manifest } = await load(renderModule(files));
    for (const { path, bytes } of files) {
      const asset = assets.get(path);
      expect(asset && Buffer.from(asset.bytes).equals(bytes), path).toBe(true);
      expect(asset?.contentType).toBe(CONTENT_TYPES[path.slice(path.lastIndexOf("."))]);
      expect(asset?.hash).toBe(createHash("sha256").update(bytes).digest("hex"));
      expect(assets.get(path), "decoded once").toBe(asset);
    }
    expect(manifest.map((entry) => entry.path)).toEqual(files.map((file) => file.path));
    for (const path of ["", "/index.html", "assets", "../index.html", "constructor", "__proto__", "toString"])
      expect(assets.get(path), path).toBeUndefined();
  });
});

describe("the size budget", () => {
  it("fails a module over the budget and passes one at it", () => {
    expect(() => checkBudget(EMBEDDED_BUDGET_BYTES + 1)).toThrow(/over its budget/);
    expect(() => checkBudget(EMBEDDED_BUDGET_BYTES)).not.toThrow();
  });

  it("refuses to write a build that breaks the policy or the budget", () => {
    temp = mkdtempSync(join(tmpdir(), "orrery-dashboard-embed-"));
    const web = join(temp, "web");
    for (const { path, bytes } of good()) {
      mkdirSync(dirname(join(web, path)), { recursive: true });
      writeFileSync(join(web, path), bytes);
    }
    const out = join(temp, "embedded.js");
    expect(() => embed({ web, out, budget: 10 })).toThrow(/over its budget/);
    expect(existsSync(out)).toBe(false);
    expect(embed({ web, out }).files).toBe(4);
    writeFileSync(join(web, "index.html"), "<script>1</script>");
    expect(() => embed({ web, out: `${out}.2` })).toThrow(/inline script/);
    expect(existsSync(`${out}.2`)).toBe(false);
  });
});

describe.runIf(existsSync(built))("the built module (dist/embedded.js)", () => {
  it("is within the budget", () => {
    expect(statSync(built).size).toBeLessThanOrEqual(EMBEDDED_BUDGET_BYTES);
  });

  it("holds a shell that loads one module script and only hashed files", async () => {
    const { assets, manifest } = (await import(pathToFileURL(built).href)) as Embedded;
    const shell = Buffer.from(assets.get("index.html")!.bytes).toString("utf8");
    expect([...shell.matchAll(/<script\b/g)]).toHaveLength(1);
    expect(shell).toMatch(/<script type="module" crossorigin src="\/dashboard\/assets\/[^"]+\.js"><\/script>/);
    expect(
      policyViolations(manifest.map(({ path }) => ({ path, bytes: Buffer.from(assets.get(path)!.bytes) }))),
    ).toEqual([]);
    for (const entry of manifest)
      expect(createHash("sha256").update(assets.get(entry.path)!.bytes).digest("hex"), entry.path).toBe(entry.hash);
    expect(manifest.some((entry) => entry.contentType === "font/woff2")).toBe(true);
    expect(readFileSync(built, "utf8")).not.toMatch(/sourceMappingURL/);
  });
});
