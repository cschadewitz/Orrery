/**
 * What the spec renderer's source may not contain (#1970).
 *
 * A view spec is untrusted, and the strongest thing that can be said about the renderer is
 * about its code, not its behaviour on the inputs somebody thought to try: there is no line
 * in `renderer/src/agent-ui/` through which a string could become markup, a URL, a style, a
 * class name or code. This reads that directory's source, the way `object-id-guard.test.ts`
 * reads the surfaces', and fails on any of:
 *
 * - an API that parses a string as markup or runs it (`dangerouslySetInnerHTML`, `innerHTML`,
 *   `eval`, `Function`, a dynamic `import()`, `createElement`);
 * - a way out of the page (`fetch`, a socket, `window`, `document`, storage, `.open(`), or a
 *   URL written into the source;
 * - an attribute that takes a URL or a style (`href`, `src`, `style`, …), on anything;
 * - an element that is not one of the few structural ones the renderer needs, or an
 *   attribute on one of those that is not on the short list, or a spread onto one;
 * - a `className` that is not written out in the source: a literal, or a literal with
 *   `textClass("<style>")` in it. Nothing computed, so nothing a spec could choose;
 * - an import from anywhere but React, the protocol, the design system and the app's own
 *   primitives, route table, notification stream and bridge types.
 *
 * Comments are stripped first: several explain what is *not* done, and that is the argument
 * and not the code. The second half is the guard's own test: each thing it bans, written
 * into a snippet, has to trip it, so a rule that stopped matching fails here rather than
 * passing quietly. The third holds the registry to the protocol's catalog and the app's CSP
 * to what it was.
 */
import { describe, expect, it } from "vitest";
import { readFileSync, readdirSync } from "node:fs";
import { dirname, join, relative, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { UI_COMPONENTS, UI_PLACEHOLDER_KIND } from "@orrery/protocol";
import { VIEW_KINDS, kindComponent } from "../src/agent-ui/registry.js";

// `node:path` rather than `new URL(relative, import.meta.url)`: the happy-dom trap
// `type-notes.ts` documents.
const here = dirname(fileURLToPath(import.meta.url));
const agentUi = join(here, "..", "src", "agent-ui");

function sources(extensions: readonly string[]): { name: string; text: string }[] {
  const found: { name: string; text: string }[] = [];
  const walk = (dir: string): void => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const path = join(dir, entry.name);
      if (entry.isDirectory()) walk(path);
      else if (extensions.some((extension) => entry.name.endsWith(extension)))
        found.push({ name: relative(agentUi, path).split(sep).join("/"), text: readFileSync(path, "utf8") });
    }
  };
  walk(agentUi);
  return found;
}

/** Block comments, JSX comments and line comments, but not the `//` of a URL in a string. */
const stripComments = (text: string): string =>
  text.replace(/\/\*[\s\S]*?\*\//g, "").replace(/(^|[^:])\/\/.*$/gm, "$1");

/** What may never appear in the renderer's code, whatever it is attached to. */
const BANNED: readonly { rule: string; pattern: RegExp }[] = [
  { rule: "markup from a string", pattern: /dangerouslySetInnerHTML|\b(?:inner|outer)HTML\b|insertAdjacentHTML/ },
  { rule: "markup from a string", pattern: /\bDOMParser\b|\bcreateContextualFragment\b|\bdocument\s*\.\s*write/ },
  { rule: "code from a string", pattern: /\beval\b|\bFunction\s*\(|\bimport\s*\(/ },
  { rule: "code from a string", pattern: /\bset(?:Timeout|Interval)\s*\(\s*["'`]/ },
  { rule: "an element made by name", pattern: /\b(?:create|clone)Element\b/ },
  { rule: "the page reached directly", pattern: /\bdocument\b|\bwindow\b|\bglobalThis\b|\bsetAttribute\b/ },
  {
    rule: "a way out of the page",
    pattern: /\bfetch\s*\(|XMLHttpRequest|WebSocket|EventSource|sendBeacon|\.open\s*\(/,
  },
  { rule: "a way out of the page", pattern: /\b(?:local|session)Storage\b|\bindexedDB\b|\bnavigator\b|\blocation\b/ },
  { rule: "a URL in the source", pattern: /\b(?:https?|javascript|data|file|blob):[^\s"'`]/i },
  {
    rule: "a URL or style attribute",
    pattern: /\b(?:href|src|srcSet|srcDoc|style|action|formAction|poster|background|xlinkHref|ping|manifest)\s*[=:]/,
  },
];

/** The elements the renderer writes itself. Everything else it draws is a design-system primitive. */
const ELEMENTS = new Set(["div", "span", "p", "ul", "li", "dl", "dt", "dd"]);

/** The attributes it writes on them. */
const ATTRIBUTES = new Set(["className", "key", "aria-hidden", "data-view-node", "data-placeholder"]);

/** Where it may import from: three packages, its own directory, and five modules of the app. */
const PACKAGES = new Set(["react", "@orrery/protocol", "@orrery/design"]);
const MODULES = [
  /* Its own files, from the directory and from `components/`. */
  /^\.\/[\w-]+\.js$/,
  /^\.\/components\/[\w-]+\.js$/,
  /^\.\/agent-ui\.css$/,
  /^\.\.\/(?:bound|budget|cells|kind|view-data)\.js$/,
  /* The design system's primitives, the route table, the notification stream, the bridge's types. */
  /^\.\.\/(?:\.\.\/)?ui\/index\.js$/,
  /^\.\.\/route-table\.js$/,
  /^\.\.\/notifications-context\.js$/,
  /^\.\.\/\.\.\/\.\.\/src\/bridge\.js$/,
];

/** A class name written out: words, and `textClass("<style>")` between them. */
const CLASS_LITERAL = /^"[\w\s-]+"$/;
const CLASS_TEMPLATE = /^\{`(?:[\w\s-]|\$\{textClass\("[\w-]+"\)\})+`\}$/;

interface Tag {
  name: string;
  /** Attribute names at the tag's own level, and `...` for a spread. */
  attributes: { name: string; value: string }[];
}

/**
 * Every JSX opening tag in `text`, with its attributes. A tag starts at a `<` that does not
 * follow an identifier (which is a type argument) and is followed by a name; its attributes
 * are read with braces and quotes balanced, so a `>` inside an expression does not end it.
 */
function tags(text: string): Tag[] {
  const found: Tag[] = [];
  const open = /(?<![\w$.)\]])<([A-Za-z][\w.]*)(?=[\s/>])/g;
  for (let match = open.exec(text); match !== null; match = open.exec(text)) {
    const tag: Tag = { name: match[1]!, attributes: [] };
    let at = match.index + match[0].length;
    for (;;) {
      while (/\s/.test(text[at] ?? "")) at += 1;
      const char = text[at];
      if (char === undefined || char === ">" || char === "/") break;
      if (char === "{") {
        const end = balanced(text, at);
        tag.attributes.push({ name: "...", value: text.slice(at, end) });
        at = end;
        continue;
      }
      const name = /^[\w:-]+/.exec(text.slice(at));
      if (name === null) break;
      at += name[0].length;
      let value = "";
      if (text[at] === "=") {
        const start = at + 1;
        const end = text[start] === "{" ? balanced(text, start) : text.indexOf(text[start]!, start + 1) + 1;
        value = text.slice(start, end);
        at = end;
      }
      tag.attributes.push({ name: name[0], value });
    }
    found.push(tag);
  }
  return found;
}

/** The index just past the `}` that closes the `{` at `start`, strings and templates skipped. */
function balanced(text: string, start: number): number {
  let depth = 0;
  for (let at = start; at < text.length; at++) {
    const char = text[at]!;
    if (char === '"' || char === "'") at = text.indexOf(char, at + 1);
    else if (char === "{") depth += 1;
    else if (char === "}" && --depth === 0) return at + 1;
    if (at < 0) break;
  }
  return text.length;
}

/** Every rule a source breaks, as `rule: what was found`. */
function violations(source: string): string[] {
  const text = stripComments(source);
  const found: string[] = [];
  for (const { rule, pattern } of BANNED) {
    const hit = pattern.exec(text);
    if (hit !== null) found.push(`${rule}: ${hit[0]}`);
  }
  for (const tag of tags(text)) {
    const intrinsic = /^[a-z]/.test(tag.name);
    if (intrinsic && !ELEMENTS.has(tag.name)) found.push(`an element outside the list: <${tag.name}>`);
    for (const { name, value } of tag.attributes) {
      if (name === "className" && !CLASS_LITERAL.test(value) && !CLASS_TEMPLATE.test(value)) {
        found.push(`a class name that is not written out: ${value}`);
      }
      if (!intrinsic) continue;
      if (name === "...") found.push(`a spread onto <${tag.name}>`);
      else if (!ATTRIBUTES.has(name)) found.push(`an attribute outside the list: ${name} on <${tag.name}>`);
    }
  }
  for (const match of text.matchAll(/\b(?:from|import)\s+"([^"]+)"/g)) {
    const from = match[1]!;
    if (!PACKAGES.has(from) && !MODULES.some((module) => module.test(from))) {
      found.push(`an import from outside the list: ${from}`);
    }
  }
  return found;
}

describe("the spec renderer's source", () => {
  const files = sources([".ts", ".tsx"]);

  it("is read: the directory holds the renderer", () => {
    const names = files.map((file) => file.name);
    expect(names).toContain("render-view.tsx");
    expect(names).toContain("registry.ts");
    expect(names.filter((name) => name.startsWith("components/")).length).toBe(Object.keys(UI_COMPONENTS).length);
  });

  it.each(files.map((file) => [file.name, file.text] as const))("%s breaks no rule", (_name, text) => {
    expect(violations(text)).toEqual([]);
  });

  it("writes elements at all, so the element rules are looking at something", () => {
    const names = new Set(files.flatMap((file) => tags(stripComments(file.text)).map((tag) => tag.name)));
    expect([...names].filter((name) => /^[a-z]/.test(name)).sort()).toEqual([...ELEMENTS].sort());
    expect(names.has("StateView")).toBe(true);
  });

  it("imports its one stylesheet, which loads nothing and sets no literal", () => {
    const sheets = sources([".css"]);
    expect(sheets.map((sheet) => sheet.name)).toEqual(["agent-ui.css"]);
    const css = sheets[0]!.text.replace(/\/\*[\s\S]*?\*\//g, "");
    expect(css).not.toMatch(/url\s*\(|@import|@font-face|expression\s*\(|image-set|attr\s*\(/i);
    /* Every selector is the renderer's own block: it restyles nothing of the app's. */
    const selectors = [...css.matchAll(/(?:^|\})\s*([^{}]+)\{/g)].map((match) => match[1]!.trim());
    expect(selectors.length).toBeGreaterThan(5);
    for (const selector of selectors) expect(selector).toMatch(/^\.orrery-agentui__[\w-]+$/);
  });
});

describe("the guard itself", () => {
  const cases: readonly [string, string, string][] = [
    ["dangerouslySetInnerHTML", `<div dangerouslySetInnerHTML={{ __html: node.text }} />`, "markup from a string"],
    ["innerHTML", `element.innerHTML = node.text;`, "markup from a string"],
    ["insertAdjacentHTML", `element.insertAdjacentHTML("beforeend", text);`, "markup from a string"],
    ["eval", `const value = eval(node.text);`, "code from a string"],
    ["Function", `const run = new Function(node.text);`, "code from a string"],
    ["a dynamic import", `const module = await import(node.kind);`, "code from a string"],
    ["a string timer", `setTimeout("go()", 10);`, "code from a string"],
    ["createElement", `return createElement(node.kind, node.props);`, "an element made by name"],
    ["document", `document.title = spec.title;`, "the page reached directly"],
    ["window", `window.orrery.shell.openExternal(node.text);`, "the page reached directly"],
    ["fetch", `await fetch(node.text);`, "a way out of the page"],
    ["window.open", `opener.open(node.text);`, "a way out of the page"],
    ["storage", `localStorage.setItem("view", node.text);`, "a way out of the page"],
    ["a URL", `const docs = "https://example.com/" + node.id;`, "a URL in the source"],
    ["a javascript: URL", `const go = "javascript:alert(1)";`, "a URL in the source"],
    ["href", `<Link href={node.text} />`, "a URL or style attribute"],
    ["src", `<Picture src={node.text} />`, "a URL or style attribute"],
    ["style", `<Stat style={{ color: node.text }} />`, "a URL or style attribute"],
    ["a style object", `const props = { style: node.props };`, "a URL or style attribute"],
    ["an anchor", `<a>{node.text}</a>`, "an element outside the list: <a>"],
    ["an image", `<img alt={node.text} />`, "an element outside the list: <img>"],
    ["a frame", `<iframe title="x" />`, "an element outside the list: <iframe>"],
    ["a script", `<script>{node.text}</script>`, "an element outside the list: <script>"],
    ["a button", `<button type="button">{node.text}</button>`, "an element outside the list: <button>"],
    ["an svg", `<svg />`, "an element outside the list: <svg>"],
    ["a handler on an element", `<div onClick={() => go(node)} />`, "an attribute outside the list: onClick on <div>"],
    ["an id from a spec", `<div id={node.id} />`, "an attribute outside the list: id on <div>"],
    ["a title on an element", `<span title={node.text} />`, "an attribute outside the list: title on <span>"],
    ["a spread onto an element", `<div {...node.props} />`, "a spread onto <div>"],
    ["a class from a spec", `<div className={node.kind} />`, "a class name that is not written out"],
    ["a class built from a spec", "<div className={`orrery-${node.kind}`} />", "a class name that is not written out"],
    [
      "a class from a spec on a primitive",
      `<StateView className={node.tone} />`,
      "a class name that is not written out",
    ],
    ["an import from a package", `import { marked } from "marked";`, "an import from outside the list: marked"],
    [
      "an import from a surface",
      `import { RunsSurface } from "../runs/runs-surface.js";`,
      "an import from outside the list",
    ],
    ["an import of node", `import { readFileSync } from "node:fs";`, "an import from outside the list: node:fs"],
    ["an import from main", `import { client } from "../../../src/main/index.js";`, "an import from outside the list"],
  ];

  it.each(cases)("is tripped by %s", (_name, snippet, rule) => {
    const found = violations(snippet);
    expect(found.some((violation) => violation.startsWith(rule))).toBe(true);
  });

  it("is not tripped by what the renderer does write", () => {
    const fine = [
      `import { useMemo, type JSX } from "react";`,
      `import { StateView, textClass } from "../ui/index.js";`,
      `import { Bound } from "../bound.js";`,
      `import "./agent-ui.css";`,
      `/* never innerHTML, never an href: see the guard */`,
      `// window.open is not used`,
      'const view = <p className={`orrery-agentui__placeholder ${textClass("caption")}`} data-placeholder={reason} />;',
      `const node = <div key={node.id} className="orrery-agentui__node" data-view-node={node.id} />;`,
      `const stat = <Stat label={node.label} {...(node.noun === undefined ? {} : { noun: node.noun })} />;`,
      `const kinds: Partial<Record<RunStatus, number>> = new Map<string, number>();`,
    ].join("\n");
    expect(violations(fine)).toEqual([]);
  });
});

describe("the registry", () => {
  it("holds one component for every kind of the protocol's catalog, and nothing else", () => {
    expect(Object.keys(VIEW_KINDS).sort()).toEqual(Object.keys(UI_COMPONENTS).sort());
    for (const kind of Object.keys(UI_COMPONENTS)) expect(kindComponent(kind)).toBeTypeOf("function");
  });

  it("answers nothing for a kind it does not hold, whatever an object would", () => {
    for (const kind of [
      "button",
      "image",
      "html",
      "constructor",
      "__proto__",
      "toString",
      "hasOwnProperty",
      "valueOf",
      UI_PLACEHOLDER_KIND,
      "",
      "Stack",
    ]) {
      expect(kindComponent(kind)).toBeUndefined();
    }
  });
});

describe("the app's content security policy", () => {
  it("is what it was: the renderer for views needed nothing opened", () => {
    const html = readFileSync(join(here, "..", "index.html"), "utf8");
    const policy = /http-equiv="Content-Security-Policy"\s+content="([^"]+)"/.exec(html)?.[1];
    expect(policy).toBe(
      "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data: orrery-file:; media-src orrery-file:",
    );
  });
});
