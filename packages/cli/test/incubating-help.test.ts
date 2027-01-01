/** `--help` for commands a release offers never describes a feature no release turns on. */
import { FEATURES } from "@orrery/core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const help = async (incubating: string): Promise<Map<string, string>> => {
  vi.stubEnv("ORRERY_INCUBATING", incubating);
  vi.resetModules();
  const { commands } = await import("../src/commands/index.js");
  return new Map(Object.entries(commands).map(([name, c]) => [name, `${c.help}\n${c.usage ?? ""}`]));
};

describe("incubating features in command help", () => {
  beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", ""));
  afterEach(() => vi.unstubAllEnvs());

  it("names none, except in a command that is itself incubating", async () => {
    const dark = FEATURES.filter((f) => f.stage === "incubating").map((f) => f.name);
    const leaks = [...(await help(""))]
      .filter(([, text]) => !/\(incubating\b/.test(text.split("\n")[0]!))
      .flatMap(([name, text]) => dark.filter((flag) => text.includes(flag)).map((flag) => `${name}: ${flag}`));
    expect(leaks).toEqual([]);
  });

  it("describes one this process was started with", async () => {
    expect((await help("")).get("serve")).not.toContain("--proxy-socket");
    expect((await help("docker-images")).get("serve")).toContain("--proxy-socket");
  });
});
