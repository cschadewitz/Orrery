/** Trailing-separator cleanup for service URLs is linear and changes nothing else (#1314). */
import { describe, expect, it } from "vitest";
import { socketUrlFor, withoutTrailingSlashes } from "@orrery/protocol";

describe("withoutTrailingSlashes (#1314)", () => {
  it.each([
    ["", ""],
    ["/", ""],
    ["///", ""],
    ["a", "a"],
    ["a/", "a"],
    ["https://api.example", "https://api.example"],
    ["https://api.example/", "https://api.example"],
    ["https://api.example///", "https://api.example"],
    ["https://api.example/v1/", "https://api.example/v1"],
    // Only the end: inner and doubled separators, case and percent-encoding stay as configured.
    ["https://API.example//v1//Path%2F/", "https://API.example//v1//Path%2F"],
    ["https://api.example/v1/?q=/", "https://api.example/v1/?q="],
    ["https://api.example\\", "https://api.example\\"],
  ])("%j -> %j", (input, expected) => {
    expect(withoutTrailingSlashes(input)).toBe(expected);
  });

  it("returns the same string when there is nothing to remove", () => {
    const value = "https://api.example/v1";
    expect(withoutTrailingSlashes(value)).toBe(value);
  });

  it("does linear work on a long run of separators that does not end the value", () => {
    // The input that made `/\/+$/` quadratic: a long run of slashes followed by something else.
    const hostile = `https://x${"/".repeat(200_000)}x`;
    const started = performance.now();
    for (let i = 0; i < 20; i++) expect(withoutTrailingSlashes(hostile)).toBe(hostile);
    expect(withoutTrailingSlashes(`https://x${"/".repeat(200_000)}`)).toBe("https://x");
    // About four million character reads in all; `/\/+$/` takes seconds for each call at this length.
    expect(performance.now() - started).toBeLessThan(5_000);
  });
});

describe("socketUrlFor (#1314)", () => {
  it.each([
    ["http://127.0.0.1:7777", "ws://127.0.0.1:7777/socket"],
    ["http://127.0.0.1:7777/", "ws://127.0.0.1:7777/socket"],
    ["https://host.example:443//", "wss://host.example:443/socket"],
    ["http://127.0.0.1:7777/base/", "ws://127.0.0.1:7777/base/socket"],
  ])("%s -> %s", (http, ws) => {
    expect(socketUrlFor(http)).toBe(ws);
  });
});
