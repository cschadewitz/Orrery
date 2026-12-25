/**
 * The parser is strict, so an option a command reads or its help names, but `OPTIONS` does not
 * declare, is refused as unknown before the command runs (#2602).
 */
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it, vi } from "vitest";
import { commands } from "../src/commands/index.js";
import { main, OPTIONS } from "../src/main.js";

const SOURCE = join(import.meta.dirname, "..", "src");
const declared = new Set(Object.keys(OPTIONS));

function sources(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) =>
    entry.isDirectory() ? sources(join(dir, entry.name)) : entry.name.endsWith(".ts") ? [join(dir, entry.name)] : [],
  );
}

describe("command options", () => {
  it("declares every option a command reads", () => {
    const undeclared = sources(SOURCE).flatMap((file) => {
      const text = readFileSync(file, "utf8");
      const read = [
        ...text.matchAll(/\bflags\.([A-Za-z]+)\b/g),
        ...text.matchAll(/\bflags\[\s*"([a-z][a-z-]*)"\s*\]/g),
        // The helpers that read one option by its name: `str(ctx, "since")`, `single(ctx, "label")`.
        ...text.matchAll(/\b[a-zA-Z]+\(ctx, "([a-z][a-z-]*)"\)/g),
      ].map((match) => match[1]!);
      return read.filter((name) => !declared.has(name)).map((name) => `${file.slice(SOURCE.length + 1)}: ${name}`);
    });
    expect(undeclared).toEqual([]);
  });

  it("declares every option the help names", () => {
    const undeclared = Object.entries(commands).flatMap(([name, command]) =>
      [...`${command.help}\n${command.usage ?? ""}`.matchAll(/(?<![\w-])--([a-z][a-z-]*)/g)]
        .map((match) => match[1]!)
        .filter((option) => !declared.has(option))
        .map((option) => `${name}: --${option}`),
    );
    expect(undeclared).toEqual([]);
  });

  it.each([
    ["recovery", "restore-files", "run", "step", "--exclusive"],
    ["coordinator", "export", "thread", "--out", "thread.md"],
    ["memory", "digest", "--since", "2026-12-01"],
    ["memory", "digest", "--until", "2026-12-01"],
  ])("takes orrery %s %s with its option", async (...argv) => {
    const written: string[] = [];
    const write = (chunk: unknown) => {
      written.push(String(chunk));
      return true;
    };
    vi.spyOn(process.stderr, "write").mockImplementation(write as never);
    vi.spyOn(process.stdout, "write").mockImplementation(write as never);
    try {
      // Nothing is there to act on; what matters is that the parser lets the command say so.
      await main([...argv, "--config", join(SOURCE, "no-such-config.yaml")]);
    } finally {
      vi.restoreAllMocks();
    }
    expect(written.join("")).not.toMatch(/unknown option/i);
  });
});
